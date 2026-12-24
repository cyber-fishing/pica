//! Welcome Launcher window surface, titlebar/search/footer chrome, and Settings/Studio views.

use rune::{Color, Cx, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::ScrollBar as _;

use super::input::{
    LAUNCHER_FILTER_KEY, LauncherAction, LauncherItem, effective_launcher_selected,
    handle_launcher_key, launcher_items_from_window,
};
use super::rows::{ICON_QUICK_WRITE, LauncherCtx};
use crate::state::{WinKey, WindowView, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::workbench_chrome::{menubar_section, mount_overlays};

impl LauncherCtx<'_> {
    fn titlebar(&self, cx: &Cx<WorkbenchState>, settings_open: bool) -> El {
        let mut chrome_insets = cx.chrome_insets();
        chrome_insets.leading = chrome_insets.leading.max(cx.titlebar_inset());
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
                        .on_press(self.wk.on_tx(|s, k, tx| {
                            if s.with_window(k, |w| w.settings_panel.is_open())
                                .unwrap_or(false)
                            {
                                crate::settings_host::close_settings(s, k, tx);
                            } else {
                                crate::workbench_host::dispatch_command_effect(
                                    s,
                                    k,
                                    crate::commands::CommandEffect::Settings,
                                    tx,
                                );
                            }
                        }))
                        .build(self.kit)
                        .cursor(rune::Cursor::Pointer)
                        .key("welcome-settings-btn"),
                ),
            )
            .build(self.kit)
    }

    fn search_bar(&self, window_view: &WindowView<'_>, filter_active: bool) -> El {
        let theme = self.theme;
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
                    .on_edit(self.wk.lens(|w| &mut w.sub.launcher_filter)),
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
                .on_press(self.wk.on_win(|w| {
                    w.sub.launcher_filter = rune::TextEdit::default();
                    w.sub.launcher_last_filter.clear();
                    w.sub.launcher_selected = 0;
                }))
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
        let mut primary_rows = col()
            .key("welcome-primary-rows")
            .w_full()
            .min_w(0.0)
            .gap(3.0);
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
            let indexed = Self {
                index: flat_idx,
                ..*self
            };
            let is_selected = flat_idx == selected_idx;
            match &item.action {
                LauncherAction::QuickNote => {
                    has_primary = true;
                    primary_rows = primary_rows.child(indexed.command_row(
                        item.key.clone(),
                        is_selected,
                        &ICON_QUICK_WRITE,
                        14.5,
                        if is_selected { theme.accent } else { theme.ink },
                        crate::i18n::tr("welcome.quick_note"),
                        theme.heading_sm,
                        Some(crate::i18n::tr("welcome.quick_note_hint")),
                        8.0,
                        &format!("{mod_key}N"),
                        self.wk.on_tx(crate::workbench_host::start_quick_note),
                    ));
                }
                LauncherAction::OpenWorkspace => {
                    has_primary = true;
                    primary_rows = primary_rows.child(indexed.command_row(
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
                        self.wk.on_tx(|s, k, tx| {
                            crate::workbench_host::dispatch_command_effect(
                                s,
                                k,
                                crate::commands::CommandEffect::OpenFolder,
                                tx,
                            );
                        }),
                    ));
                }
                LauncherAction::RecentWorkspace {
                    path,
                    pinned,
                    exists,
                    ws_idx,
                } => {
                    has_recent_ws = true;
                    recent_ws_rows = recent_ws_rows.child(indexed.recent_workspace_row(
                        item.key.clone(),
                        path,
                        *pinned,
                        *exists,
                        *ws_idx,
                        is_selected,
                    ));
                }
                LauncherAction::OpenSingleFile => {
                    single_file_open_row = Some(indexed.command_row(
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
                        self.wk.on_tx(|s, k, tx| {
                            crate::workbench_host::dispatch_menu_command(
                                s,
                                k,
                                crate::menus::MenuCommand::OpenFile,
                                tx,
                            );
                        }),
                    ));
                }
                LauncherAction::RecentFile {
                    path,
                    exists,
                    file_idx,
                } => {
                    has_recent_files = true;
                    recent_file_rows = recent_file_rows.child(indexed.recent_file_row(
                        item.key.clone(),
                        path,
                        *exists,
                        *file_idx,
                        is_selected,
                    ));
                }
            }
        }

        let mut list_body = col()
            .key("welcome-list-body")
            .w_full()
            .min_w(0.0)
            .pl(10.0)
            .pr(14.0)
            .py(8.0)
            .gap(4.0);
        if items.is_empty() {
            return list_body.child(
                col()
                    .key("welcome-no-matches-box")
                    .w_full()
                    .py(36.0)
                    .items_center()
                    .child(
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
            let mut ws_header =
                launcher_section_header(crate::i18n::tr("welcome.recent_workspaces_title"), theme)
                    .key("welcome-ws-header");
            if has_recents {
                ws_header = ws_header.child(crate::ui_kit::action_chip(
                    "welcome-clear-recents",
                    crate::i18n::tr("welcome.clear_recents"),
                    crate::ui_kit::Tone::Neutral,
                    false,
                    false,
                    theme,
                    self.wk.on_win(|w| {
                        w.sub.session_persistence.clear_recents();
                        w.sub.launcher_selected = 0;
                    }),
                ));
            }
            list_body = list_body.child(ws_header);
            list_body = list_body.child(if has_recent_ws {
                recent_ws_rows
            } else {
                row()
                    .key("welcome-recent-empty-row")
                    .w_full()
                    .pl(12.0)
                    .pr(8.0)
                    .py(4.0)
                    .child(
                        text(crate::i18n::tr("welcome.workspaces_empty"))
                            .key("welcome-recent-empty")
                            .font(theme.detail)
                            .color(theme.muted.alpha(0.85))
                            .wrap_anywhere(),
                    )
            });
        }
        if single_file_open_row.is_some() || has_recent_files {
            list_body = list_body.child(
                launcher_section_header(crate::i18n::tr("welcome.single_files_title"), theme)
                    .key("welcome-files-header"),
            );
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
        w.sub.viewport_height = rect[3];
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
    wk: &WinKey,
    titlebar: El,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let menubar = menubar_section(state, wk, theme, overlays);
    let backup = crate::workbench_chrome::build_backup_settings_card(window_view, wk, theme);
    let settings_body =
        crate::settings_host::panel_view_with_backup(window_view, cx, wk, backup, true);
    let root_el = col()
        .key("workbench")
        .label("Pica settings")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_layout_tx(wk.on_action_tx(record_launcher_layout))
        .child(col().key("workspace-chrome").w_full().child(titlebar))
        .child(menubar)
        .child(col().w_full().grow(1.0).min_h(0.0).child(settings_body));
    rune_kit::root(root_el, overlays.clone())
}

fn launcher_syntax_studio_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    wk: &WinKey,
    titlebar: El,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let menubar = menubar_section(state, wk, theme, overlays);
    let avail_width = window_view.window.sub.viewport_width.max(320.0);
    let studio_body = crate::workbench_chrome::render_syntax_studio_surface(
        state,
        window_view,
        wk,
        avail_width,
        theme,
        overlays,
    );
    let root_el = col()
        .key("workbench")
        .label("Pica Syntax Studio")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_layout_tx(wk.on_action_tx(record_launcher_layout))
        .child(
            col()
                .key("workspace-chrome")
                .w_full()
                .child(titlebar)
                .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45))),
        )
        .child(menubar)
        .child(col().w_full().grow(1.0).min_h(0.0).child(studio_body));
    rune_kit::root(root_el, overlays.clone())
}

fn launcher_footer(filter_active: bool, mod_key: &str, theme: WorkbenchTheme) -> El {
    let nav = crate::i18n::tr("welcome.launcher_footer_nav");
    let open = crate::i18n::tr("welcome.launcher_footer_open");
    let end = if filter_active {
        crate::i18n::tr("welcome.launcher_footer_clear")
    } else {
        format!(
            "{mod_key}{}",
            crate::i18n::tr("welcome.launcher_footer_direct")
        )
    };
    let footer_hint_left = format!("{nav}  ·  {open}  ·  {end}");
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
pub(in crate::view) fn welcome_window_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let kit = theme.kit();
    let wk = WinKey::new(window_key);
    mount_overlays(state, window_view, cx, window_key, theme, overlays);

    let lctx = LauncherCtx {
        digits: window_view.window.launcher_digits,
        index: usize::MAX,
        wk: &wk,
        theme,
        kit: &kit,
    };
    let settings_open = window_view.window.settings_panel.is_open();
    let studio_open = window_view.window.syntax_studio.is_open();
    let titlebar = lctx.titlebar(cx, settings_open || studio_open);
    if studio_open {
        return launcher_syntax_studio_view(state, window_view, &wk, titlebar, theme, overlays);
    }
    if settings_open {
        return launcher_settings_view(state, window_view, cx, &wk, titlebar, theme, overlays);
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
                ))
                .scroll_bar(&theme.kit()),
        );

    let wk_prev = wk.clone();
    let wk_fallback = wk.clone();
    let wk_drop = wk.clone();
    let root_el = col()
        .key("workbench")
        .label("Pica launcher")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_key_preview(move |s: &mut WorkbenchState, ev, tx| {
            handle_launcher_key(s, &wk_prev, ev, tx)
        })
        .on_key(move |s: &mut WorkbenchState, ev, tx| handle_launcher_key(s, &wk_fallback, ev, tx))
        .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
            if let Some(first) = paths.first() {
                crate::workbench_host::open_recent_path(s, &wk_drop, first, tx);
            }
        })
        .on_layout_tx(wk.on_action_tx(record_launcher_layout))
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
