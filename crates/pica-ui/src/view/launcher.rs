//! Welcome launcher screen and empty-workspace stage views.

#[allow(unused_imports)]
use super::{blocks::*, chrome_tabs::*, document::*, leaves::*, *};

/// Renders the full no-workspace Welcome screen (when launched without a folder or recents).
pub(super) fn welcome_window_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let kit = theme.kit();
    let menubar = menubar_section(state, window_key, theme, overlays);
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
        .gap(10.0)
        .fill(theme.titlebar_bg())
        .trailing(
            row()
                .shrink_by(0.0)
                .gap(4.0)
                .items_center()
                .child(crate::window::command_palette_button(theme))
                .child(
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
                    crate::workbench_host::schedule_window_frame_save(w, rect[2], rect[3]);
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
                    .child(el().w_full().h(1.0).fill(theme.rule)),
            )
            .child(menubar)
            .child(col().w_full().grow(1.0).min_h(0.0).child(settings_body));
        return rune_kit::root(root_el, overlays.clone());
    }

    let k_quick_note = window_key.to_owned();
    let k_folder = window_key.to_owned();
    let k_file = window_key.to_owned();
    let k_clear = window_key.to_owned();
    let k_filter = window_key.to_owned();

    let recents = window_view.window.sub.session_persistence.recents();
    let pinned_ws = window_view
        .window
        .sub
        .session_persistence
        .pinned_workspaces();
    let filter_needle = window_view
        .window
        .sub
        .launcher_filter
        .text
        .trim()
        .to_ascii_lowercase();

    // Build separated Workspaces list (pinned first, then remaining recent folders).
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
    let recent_files: Vec<std::path::PathBuf> = recents
        .iter()
        .filter(|e| e.kind == pica_settings::RecentKind::File)
        .map(|e| e.path.clone())
        .collect();

    let total_ws = workspace_entries.len();
    let filtered_ws: Vec<(std::path::PathBuf, bool)> = workspace_entries
        .into_iter()
        .filter(|(p, _)| {
            filter_needle.is_empty()
                || p.display()
                    .to_string()
                    .to_ascii_lowercase()
                    .contains(&filter_needle)
        })
        .collect();

    let mut workspaces_section = col().w_full().min_w(0.0).gap(8.0);
    let mut ws_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(crate::i18n::tr("welcome.workspaces_title"))
                .font(TextStyle::new(13.0, 600.0).lh(18.0))
                .color(theme.ink),
        );
    if !recents.is_empty() {
        ws_header = ws_header.child(
            rune_kit::Button::new(crate::i18n::tr("welcome.clear_recents"))
                .variant(rune_kit::ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Small)
                .on_press(move |s: &mut WorkbenchState| {
                    if let Some(w) = s.windows.get_mut(&k_clear) {
                        w.sub.session_persistence.clear_recents();
                    }
                })
                .build(&kit)
                .key("welcome-clear-recents"),
        );
    }
    workspaces_section = workspaces_section.child(ws_header);

    if total_ws > 3 || !filter_needle.is_empty() {
        workspaces_section = workspaces_section.child(
            rune::text_input(&window_view.window.sub.launcher_filter, theme.detail)
                .key("welcome-filter-input")
                .role("textbox")
                .label(crate::i18n::tr("welcome.filter_placeholder"))
                .placeholder(crate::i18n::tr("welcome.filter_placeholder"), theme.muted)
                .single_line()
                .input_mode(rune::InputMode::Text)
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .w_full()
                .px(10.0)
                .py(6.0)
                .radius(6.0)
                .fill(theme.canvas)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_edit(move |s: &mut WorkbenchState| {
                    &mut s
                        .windows
                        .get_mut(&k_filter)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .launcher_filter
                }),
        );
    }

    if filtered_ws.is_empty() {
        workspaces_section = workspaces_section.child(
            text(crate::i18n::tr("welcome.workspaces_empty"))
                .key("welcome-recent-empty")
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    } else {
        let mut list = col()
            .key("welcome-recent-list")
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        for (idx, (ws_path, is_pinned)) in filtered_ws.iter().enumerate() {
            let exists = window_view.window.sub.cached_path_exists(ws_path);
            let name = ws_path
                .file_name()
                .and_then(|n| n.to_str())
                .map_or_else(|| ws_path.display().to_string(), str::to_owned);
            let parent_text = ws_path
                .parent()
                .map_or_else(String::new, |p| p.display().to_string());
            let entry_path_open = ws_path.clone();
            let entry_path_pin = ws_path.clone();
            let entry_path_relocate = ws_path.clone();
            let entry_path_forget = ws_path.clone();
            let k_open = window_key.to_owned();
            let k_pin = window_key.to_owned();
            let k_rel = window_key.to_owned();
            let k_fgt = window_key.to_owned();

            let mut item_row = row()
                .key(format!("welcome-recent-{idx}"))
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .gap(10.0)
                .items_center()
                .justify_between()
                .radius(7.0)
                .fill(if *is_pinned {
                    theme.active_tab
                } else {
                    theme.raised
                });

            let label_block = row()
                .grow(1.0)
                .min_w(0.0)
                .gap(9.0)
                .items_center()
                .child(
                    rune::icon(&rune_kit::glyphs::FOLDER, 15.0).color(if exists {
                        theme.accent
                    } else {
                        theme.muted
                    }),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(name)
                                .font(TextStyle::new(13.0, 560.0).lh(18.0))
                                .color(if exists { theme.ink } else { theme.muted })
                                .truncate(),
                        )
                        .child(
                            text(parent_text)
                                .font(theme.detail)
                                .color(theme.muted)
                                .truncate(),
                        ),
                );

            let mut trailing = row().shrink_by(0.0).gap(4.0).items_center();
            if exists {
                item_row = item_row
                    .cursor(Cursor::Pointer)
                    .hover(theme.hover)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        crate::workbench_host::open_recent_path(s, &k_open, &entry_path_open, tx);
                    });
                trailing = trailing.child(
                    row()
                        .key(format!("welcome-pin-{idx}"))
                        .role("button")
                        .label(crate::i18n::tr(if *is_pinned {
                            "welcome.unpin_workspace"
                        } else {
                            "welcome.pin_workspace"
                        }))
                        .focusable(true)
                        .size(24.0, 24.0)
                        .center()
                        .radius(4.0)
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
                            text(if *is_pinned { "★" } else { "☆" })
                                .font(theme.detail)
                                .color(if *is_pinned {
                                    theme.accent
                                } else {
                                    theme.muted
                                })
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
                                let old_path = entry_path_relocate.clone();
                                let win = k_rel.clone();
                                let options = rune::FileDialogOptions {
                                    title: crate::i18n::tr("welcome.relocate"),
                                    ..rune::FileDialogOptions::default()
                                };
                                tx.open_folder(
                                    options,
                                    move |host: &mut WorkbenchState, res, tx| {
                                        if let Ok(Some(new_path)) = res {
                                            if let Some(w) = host.windows.get_mut(&win) {
                                                w.sub.session_persistence.relocate_recent(
                                                    &old_path,
                                                    new_path.clone(),
                                                    pica_settings::RecentKind::Folder,
                                                );
                                            }
                                            crate::workbench_host::open_recent_path(
                                                host, &win, &new_path, tx,
                                            );
                                        }
                                    },
                                );
                            })
                            .build(&kit)
                            .key(format!("welcome-relocate-{idx}")),
                    );
            }

            trailing = trailing.child(
                row()
                    .key(format!("welcome-forget-{idx}"))
                    .role("button")
                    .label(crate::i18n::tr("welcome.forget"))
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(4.0)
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

            item_row = item_row.child(label_block).child(trailing);
            list = list.child(item_row);
        }
        workspaces_section = workspaces_section.child(list);
    }

    let mut card = col()
        .key("welcome-screen")
        .w_full()
        .max_w(620.0)
        .padding(28.0)
        .gap(18.0)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme.paper)
        .border(1.0, theme.rule.alpha(0.55))
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(crate::i18n::tr("welcome.title"))
                        .key("welcome-title")
                        .font(theme.title)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(crate::i18n::tr("welcome.subtitle"))
                        .key("welcome-subtitle")
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
        .child(
            // Hero Quick Note launcher bar + primary folder / single-file actions.
            col()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(
                    row()
                        .key("welcome-quick-note")
                        .role("button")
                        .label(crate::i18n::tr("welcome.quick_note"))
                        .focusable(true)
                        .w_full()
                        .min_w(0.0)
                        .px(14.0)
                        .py(12.0)
                        .gap(12.0)
                        .items_center()
                        .justify_between()
                        .radius(8.0)
                        .cursor(Cursor::Pointer)
                        .fill(theme.accent.alpha(if theme.dark { 0.18 } else { 0.10 }))
                        .hover(theme.accent.alpha(if theme.dark { 0.25 } else { 0.16 }))
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::start_quick_note(s, &k_quick_note, tx);
                        })
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text(crate::i18n::tr("welcome.quick_note"))
                                        .font(TextStyle::new(14.0, 620.0).lh(20.0))
                                        .color(theme.accent)
                                        .truncate(),
                                )
                                .child(
                                    text(crate::i18n::tr("welcome.quick_note_hint"))
                                        .font(theme.detail)
                                        .color(theme.muted)
                                        .wrap_anywhere(),
                                ),
                        )
                        .child(
                            text("→")
                                .font(TextStyle::new(15.0, 600.0).lh(20.0))
                                .color(theme.accent)
                                .shrink_by(0.0)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            rune_kit::Button::new(crate::i18n::tr("welcome.open_folder"))
                                .variant(rune_kit::ButtonVariant::Submit)
                                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                    crate::workbench_host::dispatch_command_effect(
                                        s,
                                        &k_folder,
                                        crate::commands::CommandEffect::OpenFolder,
                                        tx,
                                    );
                                })
                                .build(&kit)
                                .key("welcome-open-folder"),
                        )
                        .child(
                            rune_kit::Button::new(crate::i18n::tr("welcome.open_file_single"))
                                .variant(rune_kit::ButtonVariant::Outline)
                                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                    crate::workbench_host::dispatch_menu_command(
                                        s,
                                        &k_file,
                                        crate::menus::MenuCommand::OpenFile,
                                        tx,
                                    );
                                })
                                .build(&kit)
                                .key("welcome-open-file"),
                        ),
                ),
        )
        .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.55)))
        .child(workspaces_section);

    if !recent_files.is_empty() {
        let mut files_list = col()
            .key("welcome-recent-files")
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        files_list = files_list.child(
            text(crate::i18n::tr("welcome.recent_files_title"))
                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                .color(theme.muted),
        );
        for (idx, fpath) in recent_files.iter().take(5).enumerate() {
            let exists = window_view.window.sub.cached_path_exists(fpath);
            let fname = fpath
                .file_name()
                .and_then(|n| n.to_str())
                .map_or_else(|| fpath.display().to_string(), str::to_owned);
            let parent_text = fpath
                .parent()
                .map_or_else(String::new, |p| p.display().to_string());
            let k_open = window_key.to_owned();
            let k_fgt = window_key.to_owned();
            let open_p = fpath.clone();
            let fgt_p = fpath.clone();
            let mut frow = row()
                .key(format!("welcome-file-{idx}"))
                .w_full()
                .min_w(0.0)
                .px(9.0)
                .py(6.0)
                .gap(8.0)
                .items_center()
                .justify_between()
                .radius(6.0)
                .fill(theme.raised);
            if exists {
                frow = frow.cursor(Cursor::Pointer).hover(theme.hover).on_press_tx(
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
            frow = frow
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(rune::icon(&rune_kit::glyphs::FILE, 13.5).color(theme.muted))
                        .child(
                            text(fname)
                                .font(theme.detail)
                                .color(if exists { theme.ink } else { theme.muted })
                                .truncate()
                                .shrink_by(0.0),
                        )
                        .child(
                            text(parent_text)
                                .font(TextStyle::new(11.0, 400.0).lh(14.0))
                                .color(theme.muted)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                )
                .child(
                    row()
                        .key(format!("welcome-file-forget-{idx}"))
                        .role("button")
                        .label(crate::i18n::tr("welcome.forget"))
                        .focusable(true)
                        .size(22.0, 22.0)
                        .center()
                        .radius(4.0)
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
            files_list = files_list.child(frow);
        }
        card = card
            .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.55)))
            .child(files_list);
    }

    let key_layout = window_key.to_owned();
    let key_drop = window_key.to_owned();
    let root_el = col()
        .key("workbench")
        .label("Pica welcome")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_key(input::key::<WorkbenchState>)
        .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
            if let Some(first) = paths.first() {
                crate::workbench_host::open_recent_path(s, &key_drop, first, tx);
            }
        })
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            if let Some(w) = s.windows.get_mut(&key_layout) {
                crate::workbench_host::schedule_window_frame_save(w, rect[2], rect[3]);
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
                .child(el().w_full().h(1.0).fill(theme.rule)),
        )
        .child(menubar)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .px(24.0)
                .py(24.0)
                .scroll(ScrollSpec::default())
                .child(card),
        );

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
