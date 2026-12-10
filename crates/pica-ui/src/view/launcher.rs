//! Compact keyboard-first Welcome Launcher and empty-workspace stage views.

#[allow(unused_imports)]
use super::{blocks::*, chrome_tabs::*, document::*, leaves::*, *};
use rune::Tx;

/// Element key of the Launcher's autofocused Spotlight-style search/filter input.
pub(crate) const LAUNCHER_FILTER_KEY: &str = "welcome-filter-input";

static ICON_QUICK_WRITE: rune::Icon = rune::Icon {
    name: "pica-launcher-quick-write",
    view: 16.0,
    body: r#"<path d="M11.6 2.4L13.6 4.4L6.1 11.9L3.2 12.8L4.1 9.9L11.6 2.4Z" stroke="currentColor" stroke-linejoin="round"/><path d="M9.8 4.2L11.8 6.2" stroke="currentColor"/>"#,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum LauncherAction {
    QuickNote,
    OpenWorkspace,
    RecentWorkspace {
        path: std::path::PathBuf,
        pinned: bool,
        exists: bool,
        ws_idx: usize,
    },
    OpenSingleFile,
    RecentFile {
        path: std::path::PathBuf,
        exists: bool,
        file_idx: usize,
    },
}

#[derive(Clone, Debug)]
struct LauncherItem {
    key: String,
    action: LauncherAction,
}

fn launcher_items_from_window(window: &crate::state::WindowState) -> Vec<LauncherItem> {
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
    let mut workspace_entries: Vec<(std::path::PathBuf, bool)> = Vec::new();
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

    let recent_files: Vec<std::path::PathBuf> = recents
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

fn effective_launcher_selected(window: &crate::state::WindowState, item_count: usize) -> usize {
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

fn open_relocate_workspace_dialog(window_key: &str, old_path: std::path::PathBuf, tx: &mut Tx) {
    let win = window_key.to_owned();
    let options = rune::FileDialogOptions {
        title: crate::i18n::tr("welcome.relocate"),
        ..rune::FileDialogOptions::default()
    };
    tx.open_folder(options, move |host: &mut WorkbenchState, res, tx| {
        if let Ok(Some(new_path)) = res {
            if let Some(w) = host.windows.get_mut(&win) {
                w.sub.session_persistence.relocate_recent(
                    &old_path,
                    new_path.clone(),
                    pica_settings::RecentKind::Folder,
                );
            }
            crate::workbench_host::open_recent_path(host, &win, &new_path, tx);
        }
    });
}

/// Handles keyboard-first navigation (`↑`/`↓`, `Tab`/`Shift+Tab`, `Home`/`End`,
/// `Enter`, and `Esc`) while the compact Welcome Launcher is active.
pub(crate) fn handle_launcher_key(
    state: &mut WorkbenchState,
    window_key: &str,
    event: &rune::KeyEvent,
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
        && (matches!(event.key, rune::Key::Command('n'))
            || matches!(&event.key, rune::Key::Text(t) if t == "n"));
    let mac_ctrl_up = cfg!(target_os = "macos")
        && ctrl_only
        && (matches!(event.key, rune::Key::Command('p'))
            || matches!(&event.key, rune::Key::Text(t) if t == "p"));

    let step_delta: Option<isize> = if (plain_mods
        && ((matches!(event.key, rune::Key::Down) && !event.mods.shift)
            || (matches!(event.key, rune::Key::Tab) && !event.mods.shift)))
        || mac_ctrl_down
    {
        Some(1)
    } else if (plain_mods
        && ((matches!(event.key, rune::Key::Up) && !event.mods.shift)
            || (matches!(event.key, rune::Key::Tab) && event.mods.shift)))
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
            rune::Key::Home | rune::Key::End => {
                let filter_empty = state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.launcher_filter.text.is_empty());
                if !filter_empty {
                    return false;
                }
                let to_end = matches!(event.key, rune::Key::End);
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
            rune::Key::Enter if !tx.key_repeat() => {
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
            rune::Key::Escape => {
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

fn display_compact_path(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from);
    if let Some(home_dir) = home
        && let Ok(rel) = path.strip_prefix(&home_dir)
    {
        if rel.as_os_str().is_empty() {
            return "~".to_owned();
        }
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

fn enter_pill(theme: WorkbenchTheme) -> El {
    row()
        .shrink_by(0.0)
        .px(6.0)
        .py(2.0)
        .radius(4.0)
        .fill(theme.accent.alpha(if theme.dark { 0.24 } else { 0.14 }))
        .child(
            text("↵")
                .font(TextStyle::new(11.0, 620.0).lh(14.0))
                .color(theme.accent)
                .a11y_hidden(),
        )
}

fn shortcut_hint(label: &str, selected: bool, theme: WorkbenchTheme) -> El {
    text(label)
        .font(TextStyle::new(11.0, 500.0).lh(14.0))
        .color(if selected {
            theme.accent.alpha(0.85)
        } else {
            theme.muted.alpha(0.85)
        })
        .shrink_by(0.0)
        .a11y_hidden()
}

/// Renders the compact, keyboard-first Welcome Launcher (or full Settings when opened from it).
pub(super) fn welcome_window_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let kit = theme.kit();
    mount_overlays(state, window_view, cx, window_key, theme, overlays);

    let mut chrome_insets = cx.chrome_insets();
    chrome_insets.leading = chrome_insets.leading.max(cx.titlebar_inset());
    let k_settings_btn = window_key.to_owned();
    let settings_open_on_welcome = window_view.window.settings_panel.is_open();
    let titlebar = rune_kit::WindowTitlebar::from_insets(chrome_insets)
        .key("workspace-titlebar")
        .height(if chrome_insets.height > 0.0 {
            chrome_insets.height
        } else {
            crate::window::TITLEBAR_HEIGHT
        })
        .top_padding(chrome_insets.top)
        .leading_padding(if chrome_insets.leading > 0.0 {
            10.0
        } else {
            12.0
        })
        .gap(8.0)
        .fill(theme.titlebar_bg())
        .trailing(
            row().shrink_by(0.0).gap(4.0).items_center().child(
                rune_kit::IconButton::new(&crate::workbench_chrome::ICON_SETTINGS)
                    .variant(rune_kit::IconButtonVariant::GhostMuted)
                    .control_size(rune_kit::ControlSize::Regular)
                    .pressed(settings_open_on_welcome)
                    .label(crate::i18n::tr("settings.title"))
                    .help(crate::i18n::tr("settings.title"))
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let is_open = s
                            .windows
                            .get(&k_settings_btn)
                            .is_some_and(|w| w.settings_panel.is_open());
                        if is_open {
                            if let Some(w) = s.windows.get_mut(&k_settings_btn) {
                                w.settings_panel.set_open(false);
                                w.sub.active_surface = ActiveSurface::Document;
                            }
                            crate::window::sync_launcher_window_size(s, &k_settings_btn, tx);
                        } else {
                            crate::workbench_host::dispatch_command_effect(
                                s,
                                &k_settings_btn,
                                crate::commands::CommandEffect::Settings,
                                tx,
                            );
                        }
                    })
                    .build(&kit)
                    .key("welcome-settings-btn"),
            ),
        )
        .build(&kit);

    if settings_open_on_welcome {
        let menubar = menubar_section(state, window_key, theme, overlays);
        let key_layout = window_key.to_owned();
        let settings_body =
            crate::settings_host::panel_view_with_backup(window_view, cx, window_key, None);
        let root_el = col()
            .key("workbench")
            .label("Pica settings")
            .w_full()
            .h_full()
            .fill(theme.canvas)
            .on_key(input::key::<WorkbenchState>)
            .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
                if let Some(w) = s.windows.get_mut(&key_layout) {
                    w.last_window_size = Some([rect[2].round(), rect[3].round()]);
                    if (w.sub.viewport_width - rect[2]).abs() <= 0.5 {
                        tx.live_only();
                    } else {
                        w.sub.viewport_width = rect[2];
                    }
                }
            })
            .child(
                col()
                    .key("workspace-chrome")
                    .w_full()
                    .child(titlebar)
                    .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45))),
            )
            .child(menubar)
            .child(col().w_full().grow(1.0).min_h(0.0).child(settings_body));
        return rune_kit::root(root_el, overlays.clone());
    }

    let items = launcher_items_from_window(window_view.window);
    let selected_idx = effective_launcher_selected(window_view.window, items.len());
    let filter_active = !window_view
        .window
        .sub
        .launcher_filter
        .text
        .trim()
        .is_empty();
    let recents = window_view.window.sub.session_persistence.recents();
    let mod_key = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    let shift_mod_key = if cfg!(target_os = "macos") {
        "⇧⌘"
    } else {
        "Ctrl+Shift+"
    };

    // Spotlight-style frameless search/filter bar right below the minimal titlebar.
    let k_filter = window_key.to_owned();
    let k_clear_filter = window_key.to_owned();
    let mut search_bar = row()
        .key("welcome-search-bar")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
        .gap(10.0)
        .items_center()
        .fill(theme.canvas)
        .child(
            rune::icon(&crate::workbench_chrome::ICON_SEARCH, 15.0)
                .color(theme.muted)
                .shrink_by(0.0),
        )
        .child(
            rune::text_input(
                &window_view.window.sub.launcher_filter,
                TextStyle::new(14.0, 420.0).lh(20.0),
            )
            .key(LAUNCHER_FILTER_KEY)
            .role("searchbox")
            .label(crate::i18n::tr("welcome.launcher_search_placeholder"))
            .placeholder(
                crate::i18n::tr("welcome.launcher_search_placeholder"),
                theme.muted.alpha(0.8),
            )
            .single_line()
            .autofocus()
            .input_mode(rune::InputMode::Search)
            .color(theme.ink)
            .caret(theme.accent, theme.selection)
            .grow(1.0)
            .min_w(0.0)
            .px(2.0)
            .py(2.0)
            .fill(Color::TRANSPARENT)
            .on_edit(move |s: &mut WorkbenchState| {
                &mut s
                    .windows
                    .get_mut(&k_filter)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .launcher_filter
            }),
        );

    if filter_active {
        search_bar = search_bar.child(
            row()
                .key("welcome-filter-clear")
                .role("button")
                .label(crate::i18n::tr("welcome.launcher_footer_clear"))
                .focusable(true)
                .size(22.0, 22.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .on_press(move |s: &mut WorkbenchState| {
                    if let Some(w) = s.windows.get_mut(&k_clear_filter) {
                        w.sub.launcher_filter = rune::TextEdit::default();
                        w.sub.launcher_last_filter.clear();
                        w.sub.launcher_selected = 0;
                    }
                })
                .child(
                    rune::icon(&rune_kit::glyphs::CLOSE, 10.0)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );
    }

    // Partition unified indexed items into clean visual groups while keeping
    // exact keyboard selection order (0..items.len()).
    let mut primary_rows = col().w_full().min_w(0.0).gap(3.0);
    let mut recent_ws_rows = col()
        .key("welcome-recent-list")
        .w_full()
        .min_w(0.0)
        .gap(2.0);
    let mut single_file_open_row: Option<El> = None;
    let mut recent_file_rows = col()
        .key("welcome-recent-files")
        .w_full()
        .min_w(0.0)
        .gap(2.0);

    let mut has_primary = false;
    let mut has_recent_ws = false;
    let mut has_recent_files = false;

    let selected_fill = theme.accent.alpha(if theme.dark { 0.16 } else { 0.10 });
    let selected_hover = theme.accent.alpha(if theme.dark { 0.21 } else { 0.15 });
    let selected_icon_bg = theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 });

    for (flat_idx, item) in items.iter().enumerate() {
        let is_selected = flat_idx == selected_idx;
        let row_fill = if is_selected {
            selected_fill
        } else {
            Color::TRANSPARENT
        };
        let row_hover = if is_selected {
            selected_hover
        } else {
            theme.hover
        };

        match &item.action {
            LauncherAction::QuickNote => {
                has_primary = true;
                let k_open = window_key.to_owned();
                let shortcut = format!("{mod_key}N");
                let mut trailing = row()
                    .shrink_by(0.0)
                    .gap(6.0)
                    .items_center()
                    .child(shortcut_hint(&shortcut, is_selected, theme));
                if is_selected {
                    trailing = trailing.child(enter_pill(theme));
                }
                let el_row = row()
                    .key(item.key.clone())
                    .role("option")
                    .a11y_selected(is_selected)
                    .label(crate::i18n::tr("welcome.quick_note"))
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(8.0)
                    .gap(10.0)
                    .items_center()
                    .justify_between()
                    .radius(8.0)
                    .cursor(Cursor::Pointer)
                    .fill(row_fill)
                    .hover(row_hover)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        crate::workbench_host::start_quick_note(s, &k_open, tx);
                    })
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(10.0)
                            .items_center()
                            .child(
                                row()
                                    .size(28.0, 28.0)
                                    .center()
                                    .radius(7.0)
                                    .shrink_by(0.0)
                                    .fill(if is_selected {
                                        selected_icon_bg
                                    } else {
                                        theme.raised
                                    })
                                    .child(rune::icon(&ICON_QUICK_WRITE, 14.5).color(theme.accent)),
                            )
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(1.0)
                                    .child(
                                        text(crate::i18n::tr("welcome.quick_note"))
                                            .font(TextStyle::new(13.5, 580.0).lh(18.0))
                                            .color(theme.ink)
                                            .truncate(),
                                    )
                                    .child(
                                        text(crate::i18n::tr("welcome.quick_note_hint"))
                                            .font(TextStyle::new(11.5, 400.0).lh(15.0))
                                            .color(theme.muted)
                                            .truncate(),
                                    ),
                            ),
                    )
                    .child(trailing);
                primary_rows = primary_rows.child(el_row);
            }
            LauncherAction::OpenWorkspace => {
                has_primary = true;
                let k_open = window_key.to_owned();
                let shortcut = format!("{mod_key}O");
                let mut trailing = row()
                    .shrink_by(0.0)
                    .gap(6.0)
                    .items_center()
                    .child(shortcut_hint(&shortcut, is_selected, theme));
                if is_selected {
                    trailing = trailing.child(enter_pill(theme));
                }
                let el_row =
                    row()
                        .key(item.key.clone())
                        .role("option")
                        .a11y_selected(is_selected)
                        .label(crate::i18n::tr("welcome.open_workspace_title"))
                        .w_full()
                        .min_w(0.0)
                        .px(10.0)
                        .py(8.0)
                        .gap(10.0)
                        .items_center()
                        .justify_between()
                        .radius(8.0)
                        .cursor(Cursor::Pointer)
                        .fill(row_fill)
                        .hover(row_hover)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::dispatch_command_effect(
                                s,
                                &k_open,
                                crate::commands::CommandEffect::OpenFolder,
                                tx,
                            );
                        })
                        .child(
                            row()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(10.0)
                                .items_center()
                                .child(
                                    row()
                                        .size(28.0, 28.0)
                                        .center()
                                        .radius(7.0)
                                        .shrink_by(0.0)
                                        .fill(if is_selected {
                                            selected_icon_bg
                                        } else {
                                            theme.raised
                                        })
                                        .child(rune::icon(&rune_kit::glyphs::FOLDER, 14.5).color(
                                            if is_selected { theme.accent } else { theme.ink },
                                        )),
                                )
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .gap(1.0)
                                        .child(
                                            text(crate::i18n::tr("welcome.open_workspace_title"))
                                                .font(TextStyle::new(13.5, 560.0).lh(18.0))
                                                .color(theme.ink)
                                                .truncate(),
                                        )
                                        .child(
                                            text(crate::i18n::tr("welcome.open_workspace_hint"))
                                                .font(TextStyle::new(11.5, 400.0).lh(15.0))
                                                .color(theme.muted)
                                                .truncate(),
                                        ),
                                ),
                        )
                        .child(trailing);
                primary_rows = primary_rows.child(el_row);
            }
            LauncherAction::RecentWorkspace {
                path,
                pinned,
                exists,
                ws_idx,
            } => {
                has_recent_ws = true;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map_or_else(|| path.display().to_string(), str::to_owned);
                let parent_text = path.parent().map_or_else(String::new, display_compact_path);
                let entry_path_open = path.clone();
                let entry_path_pin = path.clone();
                let entry_path_relocate = path.clone();
                let entry_path_forget = path.clone();
                let k_open = window_key.to_owned();
                let k_pin = window_key.to_owned();
                let k_rel = window_key.to_owned();
                let k_fgt = window_key.to_owned();

                let mut item_row = row()
                    .key(item.key.clone())
                    .role("option")
                    .a11y_selected(is_selected)
                    .label(name.clone())
                    .w_full()
                    .min_w(0.0)
                    .pl(10.0)
                    .pr(8.0)
                    .py(7.0)
                    .gap(8.0)
                    .items_center()
                    .justify_between()
                    .radius(8.0)
                    .fill(row_fill);

                if *exists {
                    item_row = item_row
                        .cursor(Cursor::Pointer)
                        .hover(row_hover)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::open_recent_path(
                                s,
                                &k_open,
                                &entry_path_open,
                                tx,
                            );
                        });
                }

                let mut trailing = row().shrink_by(0.0).gap(4.0).items_center();
                if *exists {
                    if is_selected {
                        trailing = trailing.child(enter_pill(theme));
                    }
                    trailing = trailing.child(
                        row()
                            .key(format!("welcome-pin-{ws_idx}"))
                            .role("button")
                            .label(crate::i18n::tr(if *pinned {
                                "welcome.unpin_workspace"
                            } else {
                                "welcome.pin_workspace"
                            }))
                            .focusable(true)
                            .size(22.0, 22.0)
                            .center()
                            .radius(5.0)
                            .cursor(Cursor::Pointer)
                            .hover(theme.hover)
                            .on_press(move |s: &mut WorkbenchState| {
                                if let Some(w) = s.windows.get_mut(&k_pin) {
                                    w.sub
                                        .session_persistence
                                        .toggle_pinned_workspace(entry_path_pin.clone());
                                }
                            })
                            .child(
                                text(if *pinned { "★" } else { "☆" })
                                    .font(theme.detail)
                                    .color(if *pinned { theme.accent } else { theme.muted })
                                    .a11y_hidden(),
                            ),
                    );
                } else {
                    trailing = trailing
                        .child(
                            rune_kit::Badge::new(crate::i18n::tr("welcome.missing"))
                                .variant(rune_kit::BadgeVariant::Warning)
                                .build(&kit),
                        )
                        .child(
                            rune_kit::Button::new(crate::i18n::tr("welcome.relocate"))
                                .variant(rune_kit::ButtonVariant::Outline)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press_tx(move |_s: &mut WorkbenchState, tx| {
                                    open_relocate_workspace_dialog(
                                        &k_rel,
                                        entry_path_relocate.clone(),
                                        tx,
                                    );
                                })
                                .build(&kit)
                                .key(format!("welcome-relocate-{ws_idx}")),
                        );
                }

                trailing = trailing.child(
                    row()
                        .key(format!("welcome-forget-{ws_idx}"))
                        .role("button")
                        .label(crate::i18n::tr("welcome.forget"))
                        .focusable(true)
                        .size(22.0, 22.0)
                        .center()
                        .radius(5.0)
                        .cursor(Cursor::Pointer)
                        .hover(theme.hover)
                        .on_press(move |s: &mut WorkbenchState| {
                            if let Some(w) = s.windows.get_mut(&k_fgt) {
                                w.sub.session_persistence.forget_recent(&entry_path_forget);
                                if w.sub
                                    .session_persistence
                                    .is_workspace_pinned(&entry_path_forget)
                                {
                                    w.sub
                                        .session_persistence
                                        .toggle_pinned_workspace(entry_path_forget.clone());
                                }
                            }
                        })
                        .child(
                            text("×")
                                .font(theme.detail)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                );

                let label_block = row()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(10.0)
                    .items_center()
                    .child(
                        row()
                            .size(28.0, 28.0)
                            .center()
                            .radius(7.0)
                            .shrink_by(0.0)
                            .fill(if is_selected {
                                selected_icon_bg
                            } else {
                                theme.raised
                            })
                            .child(rune::icon(&rune_kit::glyphs::FOLDER, 14.5).color(
                                if *exists && (is_selected || *pinned) {
                                    theme.accent
                                } else if *exists {
                                    theme.muted
                                } else {
                                    theme.muted.alpha(0.6)
                                },
                            )),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(name)
                                    .font(TextStyle::new(13.0, 560.0).lh(17.5))
                                    .color(if *exists { theme.ink } else { theme.muted })
                                    .truncate(),
                            )
                            .child(
                                text(parent_text)
                                    .font(TextStyle::new(11.0, 400.0).lh(14.5))
                                    .color(theme.muted)
                                    .truncate(),
                            ),
                    );

                recent_ws_rows = recent_ws_rows.child(item_row.child(label_block).child(trailing));
            }
            LauncherAction::OpenSingleFile => {
                let k_file = window_key.to_owned();
                let shortcut = format!("{shift_mod_key}O");
                let mut trailing = row()
                    .shrink_by(0.0)
                    .gap(6.0)
                    .items_center()
                    .child(shortcut_hint(&shortcut, is_selected, theme));
                if is_selected {
                    trailing = trailing.child(enter_pill(theme));
                }
                single_file_open_row = Some(
                    row()
                        .key(item.key.clone())
                        .role("option")
                        .a11y_selected(is_selected)
                        .label(crate::i18n::tr("welcome.open_file_single"))
                        .w_full()
                        .min_w(0.0)
                        .px(10.0)
                        .py(6.5)
                        .gap(10.0)
                        .items_center()
                        .justify_between()
                        .radius(8.0)
                        .cursor(Cursor::Pointer)
                        .fill(row_fill)
                        .hover(row_hover)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::dispatch_menu_command(
                                s,
                                &k_file,
                                crate::menus::MenuCommand::OpenFile,
                                tx,
                            );
                        })
                        .child(
                            row()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(10.0)
                                .items_center()
                                .child(
                                    row()
                                        .size(28.0, 28.0)
                                        .center()
                                        .radius(7.0)
                                        .shrink_by(0.0)
                                        .fill(if is_selected {
                                            selected_icon_bg
                                        } else {
                                            theme.raised
                                        })
                                        .child(rune::icon(&rune_kit::glyphs::FILE, 13.5).color(
                                            if is_selected {
                                                theme.accent
                                            } else {
                                                theme.muted
                                            },
                                        )),
                                )
                                .child(
                                    text(crate::i18n::tr("welcome.open_file_single"))
                                        .font(TextStyle::new(13.0, 520.0).lh(17.5))
                                        .color(theme.ink)
                                        .truncate()
                                        .grow(1.0)
                                        .min_w(0.0),
                                ),
                        )
                        .child(trailing),
                );
            }
            LauncherAction::RecentFile {
                path,
                exists,
                file_idx,
            } => {
                has_recent_files = true;
                let fname = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map_or_else(|| path.display().to_string(), str::to_owned);
                let parent_text = path.parent().map_or_else(String::new, display_compact_path);
                let k_open = window_key.to_owned();
                let k_fgt = window_key.to_owned();
                let open_p = path.clone();
                let fgt_p = path.clone();

                let mut frow = row()
                    .key(item.key.clone())
                    .role("option")
                    .a11y_selected(is_selected)
                    .label(fname.clone())
                    .w_full()
                    .min_w(0.0)
                    .pl(10.0)
                    .pr(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .items_center()
                    .justify_between()
                    .radius(8.0)
                    .fill(row_fill);
                if *exists {
                    frow = frow.cursor(Cursor::Pointer).hover(row_hover).on_press_tx(
                        move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::open_single_file_mode(
                                s,
                                &k_open,
                                open_p.clone(),
                                tx,
                            );
                        },
                    );
                }

                let mut trailing = row().shrink_by(0.0).gap(4.0).items_center();
                if *exists && is_selected {
                    trailing = trailing.child(enter_pill(theme));
                }
                trailing = trailing.child(
                    row()
                        .key(format!("welcome-file-forget-{file_idx}"))
                        .role("button")
                        .label(crate::i18n::tr("welcome.forget"))
                        .focusable(true)
                        .size(22.0, 22.0)
                        .center()
                        .radius(5.0)
                        .cursor(Cursor::Pointer)
                        .hover(theme.hover)
                        .on_press(move |s: &mut WorkbenchState| {
                            if let Some(w) = s.windows.get_mut(&k_fgt) {
                                w.sub.session_persistence.forget_recent(&fgt_p);
                            }
                        })
                        .child(
                            text("×")
                                .font(theme.detail)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                );

                frow = frow
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(10.0)
                            .items_center()
                            .child(
                                row()
                                    .size(28.0, 28.0)
                                    .center()
                                    .radius(7.0)
                                    .shrink_by(0.0)
                                    .fill(if is_selected {
                                        selected_icon_bg
                                    } else {
                                        theme.raised
                                    })
                                    .child(rune::icon(&rune_kit::glyphs::FILE, 13.5).color(
                                        if is_selected {
                                            theme.accent
                                        } else {
                                            theme.muted
                                        },
                                    )),
                            )
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(1.0)
                                    .child(
                                        text(fname)
                                            .font(TextStyle::new(12.5, 520.0).lh(16.5))
                                            .color(if *exists { theme.ink } else { theme.muted })
                                            .truncate(),
                                    )
                                    .child(
                                        text(parent_text)
                                            .font(TextStyle::new(11.0, 400.0).lh(14.0))
                                            .color(theme.muted)
                                            .truncate(),
                                    ),
                            ),
                    )
                    .child(trailing);

                recent_file_rows = recent_file_rows.child(frow);
            }
        }
    }

    // Assemble the compact vertical launcher list.
    let mut list_body = col().w_full().min_w(0.0).pl(10.0).pr(14.0).py(8.0).gap(4.0);

    if items.is_empty() {
        list_body = list_body.child(
            col().w_full().py(36.0).items_center().child(
                text(crate::i18n::tr("welcome.launcher_no_matches"))
                    .key("welcome-no-matches")
                    .font(theme.detail)
                    .color(theme.muted),
            ),
        );
    } else {
        if has_primary {
            list_body = list_body.child(primary_rows);
        }

        // Recent Workspaces section sits immediately underneath "Open Workspace…".
        if has_recent_ws || !filter_active {
            let k_clear = window_key.to_owned();
            let mut ws_header = row()
                .w_full()
                .min_w(0.0)
                .pl(12.0)
                .pr(6.0)
                .pt(8.0)
                .pb(2.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(crate::i18n::tr("welcome.recent_workspaces_title"))
                        .font(TextStyle::new(11.5, 600.0).lh(15.0))
                        .color(theme.muted),
                );
            if !recents.is_empty() {
                ws_header = ws_header.child(
                    row()
                        .key("welcome-clear-recents")
                        .role("button")
                        .label(crate::i18n::tr("welcome.clear_recents"))
                        .focusable(true)
                        .px(6.0)
                        .py(2.0)
                        .radius(5.0)
                        .cursor(Cursor::Pointer)
                        .hover(theme.hover)
                        .on_press(move |s: &mut WorkbenchState| {
                            if let Some(w) = s.windows.get_mut(&k_clear) {
                                w.sub.session_persistence.clear_recents();
                                w.sub.launcher_selected = 0;
                            }
                        })
                        .child(
                            text(crate::i18n::tr("welcome.clear_recents"))
                                .font(TextStyle::new(11.5, 450.0).lh(15.0))
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                );
            }
            list_body = list_body.child(ws_header);
            if has_recent_ws {
                list_body = list_body.child(recent_ws_rows);
            } else {
                list_body = list_body.child(
                    row().w_full().pl(12.0).pr(8.0).py(4.0).child(
                        text(crate::i18n::tr("welcome.workspaces_empty"))
                            .key("welcome-recent-empty")
                            .font(TextStyle::new(12.0, 400.0).lh(16.0))
                            .color(theme.muted.alpha(0.85))
                            .wrap_anywhere(),
                    ),
                );
            }
        }

        // Single Files section.
        if single_file_open_row.is_some() || has_recent_files {
            list_body = list_body.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .pr(6.0)
                    .pt(8.0)
                    .pb(2.0)
                    .items_center()
                    .child(
                        text(crate::i18n::tr("welcome.single_files_title"))
                            .font(TextStyle::new(11.5, 600.0).lh(15.0))
                            .color(theme.muted),
                    ),
            );
            if let Some(open_row) = single_file_open_row {
                list_body = list_body.child(open_row);
            }
            if has_recent_files {
                list_body = list_body.child(recent_file_rows);
            }
        }
    }

    let footer_hint_left = if filter_active {
        format!(
            "{}  ·  {}  ·  {}",
            crate::i18n::tr("welcome.launcher_footer_nav"),
            crate::i18n::tr("welcome.launcher_footer_open"),
            crate::i18n::tr("welcome.launcher_footer_clear"),
        )
    } else {
        format!(
            "{}  ·  {}  ·  {}{}",
            crate::i18n::tr("welcome.launcher_footer_nav"),
            crate::i18n::tr("welcome.launcher_footer_open"),
            mod_key,
            crate::i18n::tr("welcome.launcher_footer_direct"),
        )
    };
    let footer_hint_right = format!(
        "{mod_key}, {}",
        crate::i18n::tr("welcome.launcher_footer_settings")
    );
    let footer = row()
        .key("welcome-footer")
        .w_full()
        .min_w(0.0)
        .h(30.0)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .justify_between()
        .fill(theme.titlebar_bg())
        .child(
            text(footer_hint_left)
                .font(TextStyle::new(11.0, 450.0).lh(14.0))
                .color(theme.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(footer_hint_right)
                .font(TextStyle::new(11.0, 450.0).lh(14.0))
                .color(theme.muted)
                .shrink_by(0.0),
        );

    let launcher_surface = col()
        .key("welcome-screen")
        .w_full()
        .max_w(640.0)
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .child(search_bar)
        .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45)))
        .child(
            col()
                .key("welcome-list-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list_body),
        );

    let key_layout = window_key.to_owned();
    let key_drop = window_key.to_owned();
    let key_prev = window_key.to_owned();
    let key_fallback = window_key.to_owned();
    let root_el = col()
        .key("workbench")
        .label("Pica launcher")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_key_preview(move |s: &mut WorkbenchState, ev, tx| {
            handle_launcher_key(s, &key_prev, ev, tx)
        })
        .on_key(move |s: &mut WorkbenchState, ev, tx| handle_launcher_key(s, &key_fallback, ev, tx))
        .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
            if let Some(first) = paths.first() {
                crate::workbench_host::open_recent_path(s, &key_drop, first, tx);
            }
        })
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            if let Some(w) = s.windows.get_mut(&key_layout) {
                w.last_window_size = Some([rect[2].round(), rect[3].round()]);
                if (w.sub.viewport_width - rect[2]).abs() <= 0.5 {
                    tx.live_only();
                } else {
                    w.sub.viewport_width = rect[2];
                }
            }
        })
        .child(
            col()
                .key("workspace-chrome")
                .w_full()
                .child(titlebar)
                .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45))),
        )
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .child(launcher_surface),
        )
        .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45)))
        .child(footer);

    rune_kit::root(root_el, overlays.clone())
}

pub(crate) fn empty_state(theme: WorkbenchTheme) -> El {
    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .px(32.0)
        .gap(12.0)
        .child(
            text(crate::i18n::tr("welcome.empty_doc_title"))
                .key("empty-title")
                .font(theme.title)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(
            text(crate::i18n::tr("welcome.empty_doc_subtitle"))
                .key("empty-message")
                .font(theme.ui)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

/// JetBrains/Craft-style direct-start writing stage displayed inside an open
/// Workspace when zero tabs are open. Offers one-click blank note creation,
/// Quick Open (`⌘P`), and up to 5 recently edited Markdown notes.
pub(crate) fn workspace_empty_stage_view(
    _state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let k_new = window_key.to_owned();
    let k_quick = window_key.to_owned();
    let recent_notes = &window_view.window.sub.empty_stage_recent_notes;

    let mut stage = col()
        .w_full()
        .max_w(520.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(5.0)
                .child(
                    text(crate::i18n::tr("welcome.empty_doc_title"))
                        .key("empty-title")
                        .font(theme.title)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(crate::i18n::tr("welcome.empty_doc_subtitle"))
                        .key("empty-message")
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    rune_kit::Button::new(crate::i18n::tr("welcome.new_blank_note"))
                        .variant(rune_kit::ButtonVariant::Submit)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::create_quick_blank_note_in_workspace(
                                s, &k_new, tx,
                            );
                        })
                        .build(&kit)
                        .key("empty-stage-new-note"),
                )
                .child(
                    rune_kit::Button::new(format!(
                        "{}  {}",
                        crate::i18n::tr("welcome.quick_open_hint"),
                        if cfg!(target_os = "macos") {
                            "⌘P"
                        } else {
                            "Ctrl+P"
                        }
                    ))
                    .variant(rune_kit::ButtonVariant::Outline)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        crate::workbench_host::dispatch_command_effect(
                            s,
                            &k_quick,
                            crate::commands::CommandEffect::QuickOpen,
                            tx,
                        );
                    })
                    .build(&kit)
                    .key("empty-stage-quick-open"),
                ),
        );

    if !recent_notes.is_empty() {
        let mut list = col()
            .key("empty-stage-recent-list")
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        list = list.child(
            text(crate::i18n::tr("welcome.recent_in_workspace"))
                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                .color(theme.muted),
        );
        for (idx, note) in recent_notes.iter().enumerate() {
            let k_open = window_key.to_owned();
            let rel = note.rel_path.clone();
            list = list.child(
                row()
                    .key(format!("empty-stage-recent-{idx}"))
                    .role("button")
                    .label(note.title.clone())
                    .focusable(true)
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(7.0)
                    .gap(8.0)
                    .items_center()
                    .radius(6.0)
                    .cursor(Cursor::Pointer)
                    .fill(theme.raised)
                    .hover(theme.hover)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let _ = crate::workbench_host::open_workspace_path_interactive(
                            s, &k_open, &rel, false, tx,
                        );
                    })
                    .child(rune::icon(&rune_kit::glyphs::FILE, 13.5).color(theme.muted))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(&note.title)
                                    .font(theme.detail)
                                    .color(theme.ink)
                                    .truncate(),
                            )
                            .child(
                                text(&note.rel_path)
                                    .font(TextStyle::new(11.0, 400.0).lh(14.0))
                                    .color(theme.muted)
                                    .truncate(),
                            ),
                    ),
            );
        }
        stage = stage
            .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.5)))
            .child(list);
    }

    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .px(32.0)
        .py(24.0)
        .scroll(ScrollSpec::default())
        .child(stage)
}
