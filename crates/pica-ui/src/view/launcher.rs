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
    crate::ui_kit::status_badge("↵", crate::ui_kit::Tone::Accent, theme)
        .px(6.0)
        .radius(4.0)
}

fn shortcut_hint(label: &str, selected: bool, theme: WorkbenchTheme) -> El {
    text(label)
        .font(theme.caption)
        .color(if selected {
            theme.accent.alpha(0.85)
        } else {
            theme.muted.alpha(0.85)
        })
        .shrink_by(0.0)
        .a11y_hidden()
}

type LauncherPressHandler = Box<dyn Fn(&mut WorkbenchState, &mut Tx)>;

#[derive(Clone, Copy)]
struct LauncherCtx<'a> {
    window_key: &'a str,
    theme: WorkbenchTheme,
    kit: &'a rune_kit::Kit,
}

impl LauncherCtx<'_> {
    #[allow(clippy::too_many_arguments)]
    fn option_row(
        &self,
        key: String,
        is_selected: bool,
        icon: &'static rune::Icon,
        icon_size: f32,
        icon_color: Color,
        title: String,
        title_font: TextStyle,
        title_color: Color,
        subtitle: Option<String>,
        pad_r: f32,
        pad_y: f32,
        gap: f32,
        trailing: El,
        on_press: Option<LauncherPressHandler>,
    ) -> El {
        let theme = self.theme;
        let selected_fill = theme.accent.alpha(if theme.dark { 0.16 } else { 0.10 });
        let selected_hover = theme.accent.alpha(if theme.dark { 0.21 } else { 0.15 });
        let selected_icon_bg = theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 });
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

        let mut el_row = row()
            .key(key)
            .role("option")
            .a11y_selected(is_selected)
            .label(title.clone())
            .w_full()
            .min_w(0.0)
            .pl(10.0)
            .pr(pad_r)
            .py(pad_y)
            .gap(gap)
            .items_center()
            .justify_between()
            .radius(8.0)
            .fill(row_fill);
        if let Some(handler) = on_press {
            el_row = el_row
                .cursor(Cursor::Pointer)
                .hover(row_hover)
                .on_press_tx(move |s: &mut WorkbenchState, tx| handler(s, tx));
        }

        let icon_badge = row()
            .size(28.0, 28.0)
            .center()
            .radius(7.0)
            .shrink_by(0.0)
            .fill(if is_selected {
                selected_icon_bg
            } else {
                theme.raised
            })
            .child(rune::icon(icon, icon_size).color(icon_color));

        let text_block = if let Some(sub) = subtitle {
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(title).font(title_font).color(title_color).truncate())
                .child(text(sub).font(theme.caption).color(theme.muted).truncate())
        } else {
            text(title)
                .font(title_font)
                .color(title_color)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
        };

        el_row
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(10.0)
                    .items_center()
                    .child(icon_badge)
                    .child(text_block),
            )
            .child(trailing)
    }

    #[allow(clippy::too_many_arguments)]
    fn command_row(
        &self,
        key: String,
        is_selected: bool,
        icon: &'static rune::Icon,
        icon_size: f32,
        icon_color: Color,
        title: String,
        title_font: TextStyle,
        subtitle: Option<String>,
        pad_y: f32,
        shortcut: &str,
        on_press: impl Fn(&mut WorkbenchState, &mut Tx) + 'static,
    ) -> El {
        let mut trailing = row()
            .shrink_by(0.0)
            .gap(6.0)
            .items_center()
            .child(shortcut_hint(shortcut, is_selected, self.theme));
        if is_selected {
            trailing = trailing.child(enter_pill(self.theme));
        }
        self.option_row(
            key,
            is_selected,
            icon,
            icon_size,
            icon_color,
            title,
            title_font,
            self.theme.ink,
            subtitle,
            10.0,
            pad_y,
            10.0,
            trailing,
            Some(Box::new(on_press)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn recent_row(
        &self,
        key: String,
        path: &std::path::Path,
        exists: bool,
        is_selected: bool,
        icon: &'static rune::Icon,
        icon_size: f32,
        icon_color: Color,
        pad_y: f32,
        forget_key: String,
        also_unpin: bool,
        extra_trailing: Option<El>,
        on_press: Option<LauncherPressHandler>,
    ) -> El {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| path.display().to_string(), str::to_owned);
        let parent_text = path.parent().map_or_else(String::new, display_compact_path);
        let k_fgt = self.window_key.to_owned();
        let fgt_path = path.to_path_buf();

        let mut trailing = row().shrink_by(0.0).gap(4.0).items_center();
        if exists && is_selected {
            trailing = trailing.child(enter_pill(self.theme));
        }
        if let Some(extra) = extra_trailing {
            trailing = trailing.child(extra);
        }
        trailing = trailing.child(crate::ui_kit::icon_button(
            forget_key,
            "×",
            crate::i18n::tr("welcome.forget"),
            22.0,
            self.theme,
            move |s: &mut WorkbenchState| {
                if let Some(w) = s.windows.get_mut(&k_fgt) {
                    w.sub.session_persistence.forget_recent(&fgt_path);
                    if also_unpin && w.sub.session_persistence.is_workspace_pinned(&fgt_path) {
                        w.sub
                            .session_persistence
                            .toggle_pinned_workspace(fgt_path.clone());
                    }
                }
            },
        ));

        self.option_row(
            key,
            is_selected,
            icon,
            icon_size,
            icon_color,
            name,
            self.theme.ui_strong,
            if exists {
                self.theme.ink
            } else {
                self.theme.muted
            },
            Some(parent_text),
            8.0,
            pad_y,
            8.0,
            trailing,
            on_press,
        )
    }

    fn recent_workspace_row(
        &self,
        key: String,
        path: &std::path::Path,
        pinned: bool,
        exists: bool,
        ws_idx: usize,
        is_selected: bool,
    ) -> El {
        let theme = self.theme;
        let extra = if exists {
            let k_pin = self.window_key.to_owned();
            let pin_path = path.to_path_buf();
            crate::ui_kit::button_base(
                format!("welcome-pin-{ws_idx}"),
                crate::i18n::tr(if pinned {
                    "welcome.unpin_workspace"
                } else {
                    "welcome.pin_workspace"
                }),
                theme,
            )
            .size(22.0, 22.0)
            .center()
            .radius(5.0)
            .on_press(move |s: &mut WorkbenchState| {
                if let Some(w) = s.windows.get_mut(&k_pin) {
                    w.sub
                        .session_persistence
                        .toggle_pinned_workspace(pin_path.clone());
                }
            })
            .child(
                text(if pinned { "★" } else { "☆" })
                    .font(theme.detail)
                    .color(if pinned { theme.accent } else { theme.muted })
                    .a11y_hidden(),
            )
        } else {
            let k_rel = self.window_key.to_owned();
            let rel_path = path.to_path_buf();
            row()
                .shrink_by(0.0)
                .gap(4.0)
                .items_center()
                .child(
                    rune_kit::Badge::new(crate::i18n::tr("welcome.missing"))
                        .variant(rune_kit::BadgeVariant::Warning)
                        .build(self.kit),
                )
                .child(
                    rune_kit::Button::new(crate::i18n::tr("welcome.relocate"))
                        .variant(rune_kit::ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .on_press_tx(move |_s: &mut WorkbenchState, tx| {
                            open_relocate_workspace_dialog(&k_rel, rel_path.clone(), tx);
                        })
                        .build(self.kit)
                        .key(format!("welcome-relocate-{ws_idx}")),
                )
        };
        let on_press: Option<LauncherPressHandler> = exists.then(|| {
            let k_open = self.window_key.to_owned();
            let open_path = path.to_path_buf();
            Box::new(move |s: &mut WorkbenchState, tx: &mut Tx| {
                crate::workbench_host::open_recent_path(s, &k_open, &open_path, tx);
            }) as LauncherPressHandler
        });
        let icon_color = if exists && (is_selected || pinned) {
            theme.accent
        } else if exists {
            theme.muted
        } else {
            theme.muted.alpha(0.6)
        };
        self.recent_row(
            key,
            path,
            exists,
            is_selected,
            &rune_kit::glyphs::FOLDER,
            14.5,
            icon_color,
            7.0,
            format!("welcome-forget-{ws_idx}"),
            true,
            Some(extra),
            on_press,
        )
    }

    fn recent_file_row(
        &self,
        key: String,
        path: &std::path::Path,
        exists: bool,
        file_idx: usize,
        is_selected: bool,
    ) -> El {
        let on_press: Option<LauncherPressHandler> = exists.then(|| {
            let k_open = self.window_key.to_owned();
            let open_p = path.to_path_buf();
            Box::new(move |s: &mut WorkbenchState, tx: &mut Tx| {
                crate::workbench_host::open_single_file_mode(s, &k_open, open_p.clone(), tx);
            }) as LauncherPressHandler
        });
        let icon_color = if is_selected {
            self.theme.accent
        } else {
            self.theme.muted
        };
        self.recent_row(
            key,
            path,
            exists,
            is_selected,
            &rune_kit::glyphs::FILE,
            13.5,
            icon_color,
            6.0,
            format!("welcome-file-forget-{file_idx}"),
            false,
            None,
            on_press,
        )
    }

    fn titlebar(&self, cx: &Cx<WorkbenchState>, settings_open: bool) -> El {
        let mut chrome_insets = cx.chrome_insets();
        chrome_insets.leading = chrome_insets.leading.max(cx.titlebar_inset());
        let k_settings_btn = self.window_key.to_owned();
        rune_kit::WindowTitlebar::from_insets(chrome_insets)
            .key("workspace-titlebar")
            .height(crate::window::titlebar_band_height(chrome_insets))
            .top_padding(chrome_insets.top)
            .leading_padding(if chrome_insets.leading > 0.0 {
                10.0
            } else {
                12.0
            })
            .gap(8.0)
            .fill(self.theme.titlebar_bg())
            .trailing(
                row().shrink_by(0.0).gap(4.0).items_center().child(
                    rune_kit::IconButton::new(&crate::workbench_chrome::ICON_SETTINGS)
                        .variant(rune_kit::IconButtonVariant::GhostMuted)
                        .control_size(rune_kit::ControlSize::Regular)
                        .pressed(settings_open)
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
                        .build(self.kit)
                        .key("welcome-settings-btn"),
                ),
            )
            .build(self.kit)
    }

    fn search_bar(&self, window_view: &WindowView<'_>, filter_active: bool) -> El {
        let theme = self.theme;
        let k_filter = self.window_key.to_owned();
        let k_clear_filter = self.window_key.to_owned();
        let mut bar = row()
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
                rune::text_input(&window_view.window.sub.launcher_filter, theme.ui)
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
            bar = bar.child(
                crate::ui_kit::button_base(
                    "welcome-filter-clear",
                    crate::i18n::tr("welcome.launcher_footer_clear"),
                    theme,
                )
                .size(22.0, 22.0)
                .center()
                .radius(5.0)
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
        bar
    }

    fn list_body(
        &self,
        items: &[LauncherItem],
        selected_idx: usize,
        filter_active: bool,
        has_recents: bool,
        mod_key: &str,
        shift_mod_key: &str,
    ) -> El {
        let theme = self.theme;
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
        let (mut has_primary, mut has_recent_ws, mut has_recent_files) = (false, false, false);

        for (flat_idx, item) in items.iter().enumerate() {
            let is_selected = flat_idx == selected_idx;
            match &item.action {
                LauncherAction::QuickNote => {
                    has_primary = true;
                    let k = self.window_key.to_owned();
                    primary_rows = primary_rows.child(self.command_row(
                        item.key.clone(),
                        is_selected,
                        &ICON_QUICK_WRITE,
                        14.5,
                        theme.accent,
                        crate::i18n::tr("welcome.quick_note"),
                        theme.heading_sm,
                        Some(crate::i18n::tr("welcome.quick_note_hint")),
                        8.0,
                        &format!("{mod_key}N"),
                        move |s, tx| crate::workbench_host::start_quick_note(s, &k, tx),
                    ));
                }
                LauncherAction::OpenWorkspace => {
                    has_primary = true;
                    let k = self.window_key.to_owned();
                    primary_rows = primary_rows.child(self.command_row(
                        item.key.clone(),
                        is_selected,
                        &rune_kit::glyphs::FOLDER,
                        14.5,
                        if is_selected { theme.accent } else { theme.ink },
                        crate::i18n::tr("welcome.open_workspace_title"),
                        theme.heading_sm,
                        Some(crate::i18n::tr("welcome.open_workspace_hint")),
                        8.0,
                        &format!("{mod_key}O"),
                        move |s, tx| {
                            crate::workbench_host::dispatch_command_effect(
                                s,
                                &k,
                                crate::commands::CommandEffect::OpenFolder,
                                tx,
                            );
                        },
                    ));
                }
                LauncherAction::RecentWorkspace {
                    path,
                    pinned,
                    exists,
                    ws_idx,
                } => {
                    has_recent_ws = true;
                    recent_ws_rows = recent_ws_rows.child(self.recent_workspace_row(
                        item.key.clone(),
                        path,
                        *pinned,
                        *exists,
                        *ws_idx,
                        is_selected,
                    ));
                }
                LauncherAction::OpenSingleFile => {
                    let k = self.window_key.to_owned();
                    single_file_open_row = Some(self.command_row(
                        item.key.clone(),
                        is_selected,
                        &rune_kit::glyphs::FILE,
                        13.5,
                        if is_selected {
                            theme.accent
                        } else {
                            theme.muted
                        },
                        crate::i18n::tr("welcome.open_file_single"),
                        theme.ui_strong,
                        None,
                        6.5,
                        &format!("{shift_mod_key}O"),
                        move |s, tx| {
                            crate::workbench_host::dispatch_menu_command(
                                s,
                                &k,
                                crate::menus::MenuCommand::OpenFile,
                                tx,
                            );
                        },
                    ));
                }
                LauncherAction::RecentFile {
                    path,
                    exists,
                    file_idx,
                } => {
                    has_recent_files = true;
                    recent_file_rows = recent_file_rows.child(self.recent_file_row(
                        item.key.clone(),
                        path,
                        *exists,
                        *file_idx,
                        is_selected,
                    ));
                }
            }
        }

        let mut list_body = col().w_full().min_w(0.0).pl(10.0).pr(14.0).py(8.0).gap(4.0);
        if items.is_empty() {
            return list_body.child(
                col().w_full().py(36.0).items_center().child(
                    text(crate::i18n::tr("welcome.launcher_no_matches"))
                        .key("welcome-no-matches")
                        .font(theme.detail)
                        .color(theme.muted),
                ),
            );
        }
        if has_primary {
            list_body = list_body.child(primary_rows);
        }
        if has_recent_ws || !filter_active {
            let k_clear = self.window_key.to_owned();
            let mut ws_header =
                launcher_section_header(crate::i18n::tr("welcome.recent_workspaces_title"), theme);
            if has_recents {
                ws_header = ws_header.child(crate::ui_kit::action_chip(
                    "welcome-clear-recents",
                    crate::i18n::tr("welcome.clear_recents"),
                    crate::ui_kit::Tone::Neutral,
                    false,
                    false,
                    theme,
                    move |s: &mut WorkbenchState| {
                        if let Some(w) = s.windows.get_mut(&k_clear) {
                            w.sub.session_persistence.clear_recents();
                            w.sub.launcher_selected = 0;
                        }
                    },
                ));
            }
            list_body = list_body.child(ws_header);
            list_body = list_body.child(if has_recent_ws {
                recent_ws_rows
            } else {
                row().w_full().pl(12.0).pr(8.0).py(4.0).child(
                    text(crate::i18n::tr("welcome.workspaces_empty"))
                        .key("welcome-recent-empty")
                        .font(theme.detail)
                        .color(theme.muted.alpha(0.85))
                        .wrap_anywhere(),
                )
            });
        }
        if single_file_open_row.is_some() || has_recent_files {
            list_body = list_body.child(launcher_section_header(
                crate::i18n::tr("welcome.single_files_title"),
                theme,
            ));
            if let Some(open_row) = single_file_open_row {
                list_body = list_body.child(open_row);
            }
            if has_recent_files {
                list_body = list_body.child(recent_file_rows);
            }
        }
        list_body
    }
}

fn launcher_section_header(title: String, theme: WorkbenchTheme) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .pl(12.0)
        .pr(6.0)
        .pt(8.0)
        .pb(2.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(text(title).font(theme.label_sm).color(theme.muted))
}

fn record_launcher_layout(
    state: &mut WorkbenchState,
    window_key: &str,
    rect: [f32; 4],
    tx: &mut Tx,
) {
    if let Some(w) = state.windows.get_mut(window_key) {
        w.last_window_size = Some([rect[2].round(), rect[3].round()]);
        if (w.sub.viewport_width - rect[2]).abs() <= 0.5 {
            tx.live_only();
        } else {
            w.sub.viewport_width = rect[2];
        }
    }
}

fn launcher_settings_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    titlebar: El,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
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
            record_launcher_layout(s, &key_layout, rect, tx);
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
    rune_kit::root(root_el, overlays.clone())
}

fn launcher_footer(filter_active: bool, mod_key: &str, theme: WorkbenchTheme) -> El {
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
    row()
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
                .font(theme.caption)
                .color(theme.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(footer_hint_right)
                .font(theme.caption)
                .color(theme.muted)
                .shrink_by(0.0),
        )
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

    let lctx = LauncherCtx {
        window_key,
        theme,
        kit: &kit,
    };
    let settings_open = window_view.window.settings_panel.is_open();
    let titlebar = lctx.titlebar(cx, settings_open);
    if settings_open {
        return launcher_settings_view(
            state,
            window_view,
            cx,
            window_key,
            titlebar,
            theme,
            overlays,
        );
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
    let has_recents = !window_view
        .window
        .sub
        .session_persistence
        .recents()
        .is_empty();
    let (mod_key, shift_mod_key) = if cfg!(target_os = "macos") {
        ("⌘", "⇧⌘")
    } else {
        ("Ctrl+", "Ctrl+Shift+")
    };

    let launcher_surface = col()
        .key("welcome-screen")
        .w_full()
        .max_w(640.0)
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .child(lctx.search_bar(window_view, filter_active))
        .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45)))
        .child(
            col()
                .key("welcome-list-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(lctx.list_body(
                    &items,
                    selected_idx,
                    filter_active,
                    has_recents,
                    mod_key,
                    shift_mod_key,
                )),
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
            record_launcher_layout(s, &key_layout, rect, tx);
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
        .child(launcher_footer(filter_active, mod_key, theme));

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
                .font(theme.label_sm)
                .color(theme.muted),
        );
        for (idx, note) in recent_notes.iter().enumerate() {
            let k_open = window_key.to_owned();
            let rel = note.rel_path.clone();
            list = list.child(
                crate::ui_kit::button_base(
                    format!("empty-stage-recent-{idx}"),
                    note.title.clone(),
                    theme,
                )
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .items_center()
                .radius(6.0)
                .fill(theme.raised)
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
                                .font(theme.caption)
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
