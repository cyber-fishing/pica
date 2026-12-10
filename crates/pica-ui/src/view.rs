//! The editable, Rune-native writing workbench.
//!
//! Rune elements are semantic projections of [`WorkbenchState`], never editable
//! document storage. Documents remain strictly backed by `pica-buffer::Rope` +
//! `pica-markdown` lossless CST + `pica-editor::DocumentSession`/`DisplayMap`.
//! Documents above 64 top-level blocks virtualize through `El::virtual_rows`;
//! Live mode upgrades frontmatter, math, Mermaid, syntax-highlighted code,
//! interactive 2D tables, callouts, task lists, and local media embeds while
//! immediately revealing source syntax wherever the caret or selection lands.

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::{
    Container, LeafKind, ListMarker, ProjectionPolicy, RunStyle, TableView, TokenClass,
    ViewportProjection,
};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::DocumentId;
use rune::{
    Color, Cursor, Cx, El, InlineAlign, InlineBox, ScrollSpec, Shadow, Span, TextHighlight,
    TextStyle, col, el, memo, row, text,
};
use rune_kit::ScrollBar as _;

use crate::document::{
    BlockSnapshot, DocumentSnapshot, LeafSnapshot, TextRun, block_snapshot_projected,
    block_snapshot_projected_for_caret, snapshot,
};
use crate::editor_decorations::{QuickFixPopover, diagnostic_squiggle, severity_color};
use crate::input;
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::frontmatter::{frontmatter_island_view, set_frontmatter_draft};
use crate::rich_islands::highlight::{CodeSource, HighlightSlot};
use crate::rich_islands::math::{
    block_math_element_styled_numbered, inline_math_box_sized, inline_math_spans,
};
use crate::rich_islands::media::{
    IMAGE_BOX_POINTS, MediaCallbacks, handle_media_key, leaf_media_embeds, media_island_view,
};
use crate::rich_islands::mermaid::is_mermaid_language;
use crate::rich_islands::table::{
    ActiveCellDisplay, TableCallbacks, TableModel, apply_table_op_at, enter_table_cell,
    mount_active_table_menu_overlay, table_island_view_with_edit,
};
use crate::state::{
    CachedSnapshot, WindowHost, WindowView, WorkbenchError, WorkbenchRead, WorkbenchState,
};
use crate::theme::{CalloutFamily, WorkbenchTheme, focus_color};
use crate::workbench_chrome::{
    activity_bar_view, effective_surface, main_surface_view, menubar_section, mount_overlays,
    outline_inspector_view, outline_inspector_visible, pane_tab_title, sidebar_view,
    status_bar_section,
};
use crate::workbench_host::{ActiveSurface, SidebarTab, handle_editor_file_drop};
use crate::workspace_search::{self, OpenRequest};

pub(crate) const EDITOR_KEY: &str = "editor";
pub(crate) const EDITOR_CARET: &str = "editor-caret";
const VIRTUALIZE_BLOCK_THRESHOLD: usize = 64;

/// Caret mount and blink state for the active editor pane.
///
/// While focused (`Visible`), the zero-width inline caret slot stays mounted
/// continuously and only toggles its bar fill between `theme.accent` and
/// `Color::TRANSPARENT`, preventing horizontal/vertical glyph jitter on blink
/// and keeping `.ime_cursor()` + `EDITOR_CARET` layout reads valid throughout.
#[derive(Clone)]
pub(crate) enum CaretDisplay {
    Hidden,
    Visible {
        blink_on: bool,
        live_fill: rune::Live<Color>,
        onscreen: std::rc::Rc<std::cell::Cell<bool>>,
    },
}

impl CaretDisplay {
    fn from_window(
        is_focused_pane: bool,
        window: &crate::state::WindowState,
        theme: WorkbenchTheme,
    ) -> Self {
        if is_focused_pane && window.editor_focused {
            let blink_on = window.caret_blink_visible || rune::is_headless();
            let fill = if blink_on {
                theme.accent
            } else {
                Color::TRANSPARENT
            };
            if window.caret_fill.get() != fill {
                window.caret_fill.set(fill);
            }
            Self::Visible {
                blink_on,
                live_fill: window.caret_fill.clone(),
                onscreen: std::rc::Rc::clone(&window.caret_onscreen),
            }
        } else {
            Self::Hidden
        }
    }
}

/// Builds one native window from the shared workspace and its local pane.
pub(crate) fn view(state: &WorkbenchState, cx: &mut Cx<WorkbenchState>) -> El {
    let window_key = cx
        .window_key()
        .unwrap_or(crate::state::MAIN_WINDOW_KEY)
        .to_owned();
    let Some(window_view) = state.view(Some(&window_key)) else {
        return text("This window is no longer part of the workspace.");
    };
    window_view.window.last_system_dark.set(cx.system_dark());
    let theme = crate::settings_host::applied_theme(&window_view, cx.system_dark());
    let active = window_view.active_document();
    let mut overlays: Vec<El> = Vec::new();

    if !state.has_workspace {
        return welcome_window_view(state, &window_view, cx, &window_key, theme, &mut overlays);
    }

    let active_surface = effective_surface(window_view.window);
    let is_split = window_view.window.sub.dock.pane_count() > 1;
    let active_slot = window_view.window.sub.dock.active_pane;
    let tabs = if is_split {
        // In multi-pane split mode each pane header owns its own tab strip; avoid
        // duplicating tabs inside the window titlebar.
        let ws_name = state
            .workspace
            .root()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Workspace");
        row()
            .key("document-tabs")
            .grow(1.0)
            .min_w(0.0)
            .min_h(34.0)
            .items_center()
            .child(
                text(ws_name)
                    .font(theme.detail)
                    .color(theme.muted)
                    .truncate(),
            )
    } else {
        let mut strip = row()
            .key("document-tabs")
            .role("tablist")
            .label("Open documents")
            .grow(1.0)
            .min_w(0.0)
            .h(34.0)
            .gap(4.0)
            .items_center()
            .scroll_x();
        let active_dock_pane = window_view.window.sub.dock.active();
        let has_any_tabs = !window_view.tabs().tabs().is_empty()
            || active_dock_pane.is_some_and(|p| !p.ordered_tabs().is_empty());
        for (index, &id) in window_view.tabs().tabs().iter().enumerate() {
            let is_active = active == Some(id) && active_surface == ActiveSurface::Document;
            let is_preview =
                active_dock_pane.is_some_and(|p| p.is_preview(&crate::dock::PaneTab::Document(id)));
            strip = strip.child(tab_view(
                &window_view,
                &window_key,
                active_slot,
                id,
                is_active,
                is_preview,
                index,
                theme,
            ));
        }
        // Also surface non-document tabs (PDF, Resource, Folders, Problems, Review, Settings)
        // open in the active pane so users can switch or close every surface from the tab bar.
        if let Some(dock_pane) = active_dock_pane {
            for (_handle, tab) in dock_pane.ordered_tabs() {
                if matches!(tab, crate::dock::PaneTab::Document(_)) {
                    continue;
                }
                let is_active = match (tab, &active_surface) {
                    (crate::dock::PaneTab::Pdf(a), ActiveSurface::Pdf(b))
                    | (crate::dock::PaneTab::Resource(a), ActiveSurface::Resource(b)) => a == b,
                    (crate::dock::PaneTab::Folders, ActiveSurface::FolderBrowser)
                    | (crate::dock::PaneTab::Problems, ActiveSurface::Problems)
                    | (crate::dock::PaneTab::Review, ActiveSurface::Review)
                    | (crate::dock::PaneTab::Settings, ActiveSurface::Settings) => true,
                    _ => false,
                };
                strip = strip.child(surface_tab_view(
                    &window_view,
                    &window_key,
                    active_slot,
                    tab,
                    is_active,
                    dock_pane.is_preview(tab),
                    theme,
                ));
            }
        }
        if has_any_tabs {
            let k_ov = window_key.clone();
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(strip)
                .child(
                    row()
                        .key("tab-overflow-btn")
                        .role("button")
                        .label(crate::i18n::tr("shell.tab_overflow"))
                        .focusable(true)
                        .size(24.0, 24.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(4.0)
                        .hover(theme.hover)
                        .on_press(move |s: &mut WorkbenchState| {
                            if let Some(w) = s.windows.get_mut(&k_ov) {
                                w.sub.tab_context_menu = None;
                                w.sub.tab_overflow_open =
                                    if w.sub.tab_overflow_open == Some(active_slot) {
                                        None
                                    } else {
                                        Some(active_slot)
                                    };
                            }
                        })
                        .child(
                            text("▾")
                                .font(theme.detail)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                )
        } else {
            strip
        }
    };

    let hide_ws_chrome = window_view.window.sub.session_mode.hide_workspace_chrome();
    let menubar = menubar_section(state, &window_key, theme, &mut overlays);
    let activity = if hide_ws_chrome {
        el().key("activity-bar-hidden")
    } else {
        activity_bar_view(state, &window_key, theme, &mut overlays)
    };
    let sidebar = if hide_ws_chrome {
        el().key("sidebar-hidden")
    } else {
        sidebar_view(state, &window_view, cx, &window_key, theme, &mut overlays)
    };
    let inspector = outline_inspector_view(state, &window_view, cx, &window_key, theme);
    let inspector_open = outline_inspector_visible(window_view.window);
    let sidebar_open = !hide_ws_chrome
        && (!window_view.window.sub.sidebar_collapsed || window_view.window.search_open);
    let recovery_banner =
        crate::workbench_chrome::recovery_banner_view(state, &window_view, &window_key, theme);
    let scattered_media_banner = crate::workbench_chrome::scattered_media_banner_view(
        &window_view,
        &window_key,
        &active_surface,
        theme,
    );
    let show_find = active_surface == ActiveSurface::Document;
    let find_bar = if show_find {
        el().key("find-bar-slot")
            .w_full()
            .child(find_view(&window_view, cx))
    } else {
        el().key("find-bar-slot")
    };
    let surface = main_surface_view(state, &window_view, cx, &window_key, theme, &mut overlays);
    let status_bar = status_bar_section(
        state,
        &window_view,
        &window_key,
        active,
        theme,
        &mut overlays,
    );

    mount_overlays(state, &window_view, cx, &window_key, theme, &mut overlays);

    let kit = theme.kit();
    let mut chrome_insets = cx.chrome_insets();
    chrome_insets.leading = chrome_insets.leading.max(cx.titlebar_inset());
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
        .leading({
            let k_launcher = window_key.clone();
            if hide_ws_chrome {
                row()
                    .shrink_by(0.0)
                    .items_center()
                    .gap(8.0)
                    .child(
                        row()
                            .key("titlebar-open-launcher")
                            .role("button")
                            .label(crate::i18n::tr("shell.open_launcher"))
                            .focusable(true)
                            .px(8.0)
                            .py(4.0)
                            .radius(5.0)
                            .cursor(Cursor::Pointer)
                            .hover(theme.hover)
                            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                crate::workbench_host::show_workspace_launcher(s, &k_launcher, tx);
                            })
                            .child(
                                text(format!("← {}", crate::i18n::tr("shell.open_launcher")))
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .a11y_hidden(),
                            ),
                    )
                    .child(el().w(1.0).h(15.0).fill(theme.rule.alpha(0.75)))
            } else {
                row()
                    .shrink_by(0.0)
                    .items_center()
                    .gap(6.0)
                    .child(crate::window::sidebar_toggle_button(sidebar_open, theme))
                    .child(
                        row()
                            .key("titlebar-open-launcher")
                            .role("button")
                            .label(crate::i18n::tr("shell.open_launcher"))
                            .help(crate::i18n::tr("shell.open_launcher"))
                            .focusable(true)
                            .size(26.0, 26.0)
                            .center()
                            .radius(5.0)
                            .cursor(Cursor::Pointer)
                            .hover(theme.hover)
                            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                crate::workbench_host::show_workspace_launcher(s, &k_launcher, tx);
                            })
                            .child(
                                rune::icon(&rune_kit::glyphs::FOLDER, 13.5)
                                    .color(theme.muted)
                                    .a11y_hidden(),
                            ),
                    )
                    .child(el().w(1.0).h(15.0).fill(theme.rule.alpha(0.75)))
            }
        })
        .tabs(tabs)
        .trailing({
            let mut tr_row = row()
                .shrink_by(0.0)
                .gap(4.0)
                .items_center()
                .child(crate::window::command_palette_button(theme));
            if window_view.window.sub.session_mode.is_workspace() {
                tr_row = tr_row.child(crate::window::new_window_button(theme));
            }
            tr_row.child(crate::window::outline_inspector_button(
                inspector_open,
                theme,
            ))
        })
        .build(&kit);

    let key_layout = window_key.clone();
    let key_focus = window_key.clone();
    let workbench = col()
        .key("workbench")
        .label("Pica writing workspace")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_window_focus(move |s: &mut WorkbenchState, focused, tx| {
            if let Some(w) = s.windows.get_mut(&key_focus) {
                w.window_focused = focused;
                if focused {
                    let now = tx.clock();
                    w.caret_activity_at = now;
                    w.caret_blink_visible = true;
                    tx.wake_at(now + 0.55);
                } else {
                    w.caret_blink_visible = true;
                }
            }
            if focused {
                crate::workbench_host::sync_native_menu(s, &key_focus);
            }
            tx.live_only();
        })
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            if let Some(w) = s.windows.get_mut(&key_layout) {
                crate::workbench_host::schedule_window_frame_save(w, rect[2], rect[3]);
                if (w.sub.viewport_width - rect[2]).abs() <= 0.5 {
                    tx.live_only();
                } else {
                    let was_compact = w.sub.viewport_width < 720.0;
                    let now_compact = rect[2] < 720.0;
                    w.sub.viewport_width = rect[2];
                    if now_compact && !was_compact && !w.search_open {
                        w.sub.sidebar_collapsed = true;
                    }
                }
            }
        })
        .on_key(input::key::<WorkbenchState>)
        .child(col().key("workspace-chrome").w_full().child(titlebar))
        .child(menubar)
        .child(
            row()
                .key("workspace-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(activity)
                .child(sidebar)
                .child(
                    col()
                        .key("workspace-main")
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .min_h(0.0)
                        .motion(rune::Spring::NONE)
                        .pl(if sidebar_open { 0.0 } else { 4.0 })
                        .pr(if inspector_open { 0.0 } else { 4.0 })
                        .pt(2.0)
                        .pb(4.0)
                        .child(
                            col()
                                .key("document-stage-card")
                                .w_full()
                                .grow(1.0)
                                .min_h(0.0)
                                .radius(8.0)
                                .clip_rounded(8.0)
                                .fill(theme.paper)
                                .border(
                                    1.0,
                                    if theme.dark {
                                        theme.rule.alpha(0.42)
                                    } else {
                                        theme.rule.alpha(0.55)
                                    },
                                )
                                .box_shadow(Shadow {
                                    x: 0.0,
                                    y: 1.0,
                                    blur: if theme.dark { 6.0 } else { 10.0 },
                                    spread: 0.0,
                                    color: Color::BLACK.alpha(if theme.dark { 0.16 } else { 0.05 }),
                                    inset: false,
                                })
                                .child(recovery_banner)
                                .child(scattered_media_banner)
                                .child(find_bar)
                                .child(
                                    col()
                                        .key("main-surface-slot")
                                        .w_full()
                                        .grow(1.0)
                                        .min_h(0.0)
                                        .child(surface),
                                ),
                        ),
                )
                .child(inspector),
        )
        .child(status_bar);

    rune_kit::root(workbench, overlays).on_paste_content(input::paste_content::<WorkbenchState>)
}

/// Renders the full no-workspace Welcome screen (when launched without a folder or recents).
fn welcome_window_view(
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

pub(crate) fn palette_view<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>) -> El {
    let key = cx
        .window_key()
        .unwrap_or(crate::state::MAIN_WINDOW_KEY)
        .to_owned();
    crate::commands::view(
        state,
        &state.window.palette,
        cx,
        move |state| {
            state
                .palette_mut(&key)
                .unwrap_or_else(|| unreachable!("view's Rune window exists"))
        },
        |state, effect, tx| state.command_effect(effect, tx),
    )
}

fn find_view<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>) -> El {
    if !state.window.find.is_open() {
        return el();
    }
    let key = cx
        .window_key()
        .unwrap_or(crate::state::MAIN_WINDOW_KEY)
        .to_owned();
    fn action<S: WindowHost>(
        state: &mut S,
        tx: &mut rune::Tx,
        operation: impl FnOnce(&mut crate::state::WindowViewMut<'_>) -> bool,
    ) {
        let window_key = S::event_key(tx).to_owned();
        if state.route(&window_key, operation).unwrap_or(false) {
            scroll_to_caret_smooth(state, &window_key, tx);
        }
    }
    fn close<S: WindowHost>(state: &mut S, tx: &mut rune::Tx) {
        let key = S::event_key(tx).to_owned();
        state.route(&key, |state| state.window.find.close());
        tx.focus(EDITOR_KEY, false);
    }
    crate::find::view(
        &state.window.find,
        crate::settings_host::applied_theme(state, cx.system_dark()),
        move |state| {
            state
                .find_mut(&key)
                .unwrap_or_else(|| unreachable!("view's Rune window exists"))
        },
        crate::find::FindActions::new(
            |state, tx| action(state, tx, |state| state.find(crate::find::FindStep::Next)),
            |state, tx| {
                action(state, tx, |state| {
                    state.find(crate::find::FindStep::Previous)
                })
            },
            |state, tx| action(state, tx, |state| state.replace_match(false)),
            |state, tx| action(state, tx, |state| state.replace_match(true)),
            |state, tx| action(state, tx, |state| state.find(crate::find::FindStep::Search)),
            close::<S>,
        ),
    )
}

/// Smoothly glides the document viewport to center the active caret when offscreen,
/// transparently mounting the target virtual row first for long virtualized documents.
pub(crate) fn scroll_to_caret_smooth<S: WindowHost>(
    state: &mut S,
    window_key: &str,
    tx: &mut rune::Tx,
) {
    let vrow = state
        .route(window_key, |w| {
            let doc_id = w.active_document()?;
            let doc = w.workspace.document(doc_id)?;
            if doc.syntax().top_level_count() > VIRTUALIZE_BLOCK_THRESHOLD {
                let pane_id = w.window.active_pane_id(doc_id)?;
                let caret = doc.pane(pane_id)?.selections().primary().head;
                let blk = doc
                    .syntax()
                    .top_level_index_at(caret)
                    .unwrap_or_else(|| doc.syntax().top_level_count().saturating_sub(1));
                Some(format!("vrow-{}-{blk}", document_key(doc_id)))
            } else {
                None
            }
        })
        .flatten();
    if let Some(vrow_key) = vrow {
        // First ensure the offscreen virtual row is mounted, then center the
        // exact live `EDITOR_CARET` element inside it (ignoring intermediate keyed wrappers).
        tx.scroll_center_unless_visible_in("document-scroll", vrow_key);
    }
    tx.scroll_center_unless_visible_in("document-scroll", EDITOR_CARET);
}

/// Unconditionally centers the active caret (mounting its virtual row first on
/// virtualized documents) in the vertical middle of `"document-scroll"`.
pub(crate) fn scroll_to_caret_center_always<S: WindowHost>(
    state: &mut S,
    window_key: &str,
    tx: &mut rune::Tx,
) {
    scroll_to_hunk_center(state, window_key, None, tx);
}

/// Unconditionally centers an inline review change (or the active caret) in the
/// vertical middle of `"document-scroll"`, ensuring every `↑` / `↓` jump and diff
/// mode switch places the changed text right in the center of the viewport.
pub(crate) fn scroll_to_hunk_center<S: WindowHost>(
    state: &mut S,
    window_key: &str,
    hunk_id: Option<u64>,
    tx: &mut rune::Tx,
) {
    let target = state
        .route(window_key, |w| {
            let doc_id = w.active_document()?;
            let doc = w.workspace.document(doc_id)?;
            let pane_id = w.window.active_pane_id(doc_id)?;
            let pane = doc.pane(pane_id)?;
            let caret = pane.selections().primary().head;
            let leaf_key = if pane.projection().is_read_only() {
                hunk_id
                    .map(|id| format!("agent-hunk-card-{id}"))
                    .unwrap_or_else(|| EDITOR_CARET.to_owned())
            } else {
                EDITOR_CARET.to_owned()
            };
            let vrow_key =
                (doc.syntax().top_level_count() > VIRTUALIZE_BLOCK_THRESHOLD).then(|| {
                    let blk = doc
                        .syntax()
                        .top_level_index_at(caret)
                        .unwrap_or_else(|| doc.syntax().top_level_count().saturating_sub(1));
                    format!("vrow-{}-{blk}", document_key(doc_id))
                });
            Some((vrow_key, leaf_key))
        })
        .flatten();
    if let Some((vrow_key, leaf_key)) = target {
        if let Some(vrow) = vrow_key {
            // Mount the offscreen virtual row instantly first so the second reveal
            // resolves the exact live `EDITOR_CARET` (or hunk card) across nested
            // keyed wrappers and glides it cleanly to vertical viewport center.
            tx.scroll_center_in_instant("document-scroll", vrow);
        }
        tx.scroll_center_in("document-scroll", leaf_key);
    } else {
        tx.scroll_center_in("document-scroll", EDITOR_CARET);
    }
}

/// Fast O(1) per-block height estimate for `El::virtual_row_estimates`, calibrated
/// from CST block kind, UTF-8 byte length, available text measure, and the active
/// `DocumentStyleSheet` so scrollbar thumb size and continuous glide velocity stay
/// rock-solid from frame 1 without laying out offscreen blocks.
fn estimate_virtual_block_height(
    doc: &pica_editor::DocumentSession,
    index: usize,
    avail_width: f32,
    sheet: &DocumentStyleSheet,
) -> f32 {
    use pica_markdown::SyntaxKind;
    let bytes = doc
        .syntax()
        .top_level_range(index)
        .map_or(0, |r| r.end.get().saturating_sub(r.start.get()));
    let kind = doc.syntax().top_level_kind(index);
    let body_lh = sheet.paragraph.font.line_px();
    let para_gap = sheet.paragraph.margin_bottom;
    let measure = (avail_width - 16.0).max(240.0);
    // Average logical width per UTF-8 byte across mixed CJK (~font_size/3) and
    // Latin (~0.54*font_size) prose is ~0.46 * font_size.
    let px_per_byte = (sheet.paragraph.font.size * 0.46).max(5.5);
    match kind {
        Some(SyntaxKind::BlankLines) => 1.0,
        Some(SyntaxKind::Heading) => {
            let hb = sheet.h2;
            let lines = ((bytes as f32 * (hb.font.size * 0.46)) / measure)
                .ceil()
                .clamp(1.0, 3.0);
            hb.margin_top + lines * hb.font.line_px() + hb.margin_bottom
        }
        Some(SyntaxKind::ThematicBreak) => 28.0 + para_gap,
        Some(SyntaxKind::MathBlock) => 92.0 + para_gap,
        Some(SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock) => {
            let approx_lines = (bytes as f32 / 36.0).ceil().clamp(2.0, 44.0);
            42.0 + approx_lines * sheet.code_block.font.line_px() + para_gap
        }
        Some(SyntaxKind::Table) => {
            let approx_rows = (bytes as f32 / 48.0).ceil().clamp(2.0, 36.0);
            40.0 + approx_rows * 34.0 + para_gap
        }
        Some(SyntaxKind::Frontmatter) => 84.0 + para_gap,
        Some(SyntaxKind::BlockQuote | SyntaxKind::Callout) => {
            let lines = ((bytes as f32 * px_per_byte) / (measure - 32.0).max(180.0))
                .ceil()
                .clamp(1.0, 18.0);
            24.0 + lines * body_lh + para_gap
        }
        _ => {
            let lines = ((bytes as f32 * px_per_byte) / measure)
                .ceil()
                .clamp(1.0, 24.0);
            lines * body_lh + para_gap
        }
    }
}

/// Opens the workspace search's or outline's target: the document activates
/// and the caret reveals the captured byte range. Focus returns to the editor
/// on success; failures are left for the view's `report` callback.
fn open_request<S: WindowHost>(
    state: &mut S,
    request: OpenRequest,
    tx: &mut rune::Tx,
) -> Result<DocumentId, WorkbenchError> {
    let key = S::event_key(tx).to_owned();
    match state.route(&key, |window| {
        window.window.settings_panel.set_open(false);
        window.window.sub.active_surface = ActiveSurface::Document;
        window.open_search_target(&request)
    }) {
        Some(Ok(id)) => {
            tx.focus(EDITOR_KEY, false);
            scroll_to_caret_smooth(state, &key, tx);
            Ok(id)
        }
        Some(Err(error)) => Err(error),
        None => Err(WorkbenchError::Host("unknown Rune window".to_owned())),
    }
}

/// Routes a failed open to the window's status line.
fn report<S: WindowHost>(state: &mut S, message: String, tx: &mut rune::Tx) {
    let key = S::event_key(tx).to_owned();
    state.route(&key, |window| {
        window.report(WorkbenchError::Host(message));
    });
}

/// The workspace search section: shown while `search_open` or Search tab active.
pub(crate) fn search_section<S: WindowHost>(
    state: &WindowView<'_>,
    cx: &mut Cx<S>,
    key: &str,
) -> El {
    let window_key = key.to_owned();
    el().key("search-section")
        .grow(2.0)
        .min_h(0.0)
        .w_full()
        .on_key_preview(|state: &mut S, event: &rune::KeyEvent, tx| {
            if matches!(event.key, rune::Key::Escape) {
                let key = S::event_key(tx).to_owned();
                state.route(&key, |window| {
                    window.window.search_open = false;
                    if window.window.sub.sidebar_tab == SidebarTab::Search {
                        window.window.sub.sidebar_tab = SidebarTab::Files;
                    }
                });
                tx.focus(EDITOR_KEY, false);
                true
            } else {
                false
            }
        })
        .child(workspace_search::search_view_with_palette(
            state.window.search_host.search(),
            workspace_search::SearchPalette::from_theme(crate::settings_host::applied_theme(
                state,
                cx.system_dark(),
            )),
            move |state| {
                state
                    .search_mut(&window_key)
                    .unwrap_or_else(|| unreachable!("view's Rune window exists"))
            },
            |state, tx| {
                let key = S::event_key(tx).to_owned();
                state.route(&key, |window| {
                    window.window.search_host.schedule_search(window.workspace);
                });
            },
            open_request::<S>,
            report::<S>,
        ))
}

/// Fast non-cryptographic fingerprint for memoizing unchanged blocks and outline rows.
fn fast_hash_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The outline section: tracks the active document and renders inline LaTeX math
/// inside headings using the active document's canonical CST when `MATH_PREVIEW` is on.
pub(crate) fn outline_section(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
) -> El {
    let outline = state.window.search_host.outline();
    let applied = state.window.settings_panel.applied_settings();
    let math_enabled = applied.plugins.enabled(plugin_ids::MATH_PREVIEW);
    let dark = crate::settings::resolved_dark(
        crate::settings_host::applied_theme_preference(state),
        cx.system_dark(),
    );
    let outline_palette = workspace_search::SearchPalette::from_theme(
        crate::settings_host::applied_theme(state, cx.system_dark()),
    );
    let scale = state.window.display_scale.max(1.0);
    let active_doc = state.active_document().and_then(|id| {
        let path = state.document_path(id)?;
        (outline.path() == Some(path)).then(|| state.workspace.document(id))?
    });

    // Fingerprint only heading levels & titles (not shifting byte ranges) so typing
    // in body paragraphs skips rebuilding & re-shaping all outline rows even after
    // background outline refreshes land; clicks resolve fresh ranges dynamically.
    let mut entries_hash: u64 = 0xcbf2_9ce4_8422_2325;
    for entry in outline.entries() {
        entries_hash ^= u64::from(entry.level);
        entries_hash = entries_hash.wrapping_mul(0x0100_0000_01b3);
        entries_hash ^= fast_hash_bytes(entry.title.as_bytes());
        entries_hash = entries_hash.wrapping_mul(0x0100_0000_01b3);
    }
    let phase_tag: u8 = match outline.phase() {
        workspace_search::OutlinePhase::Idle => 0,
        workspace_search::OutlinePhase::Loading if outline.entries().is_empty() => 1,
        workspace_search::OutlinePhase::Loading | workspace_search::OutlinePhase::Ready => 2,
        workspace_search::OutlinePhase::Failed(_) => 3,
        workspace_search::OutlinePhase::Cancelled => 4,
    };
    let path_hash = outline
        .path()
        .map_or(0_u64, |p| fast_hash_bytes(p.as_str().as_bytes()));
    let math_epoch = if math_enabled && active_doc.is_some() {
        Some(host.app.islands.math.ready_epoch())
    } else {
        None
    };
    let memo_id = format!("outline-section-memo-{window_key}");
    let memo_ver = (
        path_hash,
        phase_tag,
        outline.entries().len(),
        entries_hash,
        dark,
        state.window.sub.theme_epoch,
        math_epoch,
        scale.to_bits(),
    );

    el().key("outline-section")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(memo(&memo_id, memo_ver, || {
            let math_ctx = active_doc.filter(|_| math_enabled).map(|doc| {
                workspace_search::OutlineMathContext {
                    rope: doc.text(),
                    tree: doc.syntax(),
                    math: &host.app.islands.math,
                    scale,
                }
            });
            el().grow(1.0).min_h(0.0).w_full().child(
                workspace_search::outline_view_with_palette_dynamic(
                    outline,
                    outline_palette,
                    math_ctx,
                    |state: &mut WorkbenchState, tx| {
                        let key = WorkbenchState::event_key(tx).to_owned();
                        state.route(&key, |window| {
                            let active = window
                                .active_document()
                                .and_then(|id| window.document_path(id))
                                .cloned();
                            window
                                .window
                                .search_host
                                .refresh_outline(window.workspace, active.as_ref());
                        });
                    },
                    open_request::<WorkbenchState>,
                    report::<WorkbenchState>,
                    |state: &WorkbenchState, index: usize, tx: &rune::Tx| {
                        let key = WorkbenchState::event_key(tx);
                        let w = state.windows.get(key)?;
                        let live_outline = w.search_host.outline();
                        let path = live_outline.path()?.clone();
                        let entry = live_outline.entries().get(index)?;
                        Some(OpenRequest::new(path, Some(entry.caret_range())))
                    },
                ),
            )
        }))
}

/// Fixed tab width so adjacent tabs never overlap and left-aligned close buttons
/// line up at the exact same horizontal coordinate for rapid consecutive closing.
const TAB_ITEM_WIDTH: f32 = 158.0;

#[allow(clippy::too_many_arguments)]
fn tab_view(
    state: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    id: DocumentId,
    active: bool,
    is_preview: bool,
    index: usize,
    theme: WorkbenchTheme,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let title = state
        .document_path(id)
        .map_or("Unknown document", |path| path.file_name());
    let dirty = state.document_is_dirty(id).unwrap_or(false);
    let tc = theme.tab_chrome(active);
    let title_font = theme.tab_label_font(active, is_preview);
    let k_ctx = window_key.to_owned();
    let close_btn = row()
        .key(close_key(id))
        .role("button")
        .label(format!("Close {path}"))
        .focusable(true)
        .size(18.0, 18.0)
        .shrink_by(0.0)
        .center()
        .radius(4.0)
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let _ = crate::workbench_host::request_dirty_guarded_action(
                state,
                &key,
                crate::workbench_host::PendingDirtyAction::CloseDocument(id),
                tx,
            );
        })
        .child(
            rune::icon(&rune_kit::glyphs::CLOSE, 10.0)
                .color(tc.close_icon)
                .a11y_hidden(),
        );
    let tab = row()
        .key(tab_key(id))
        .role("tab")
        .label(format!(
            "{path}{}{}",
            if dirty { ", unsaved changes" } else { "" },
            if is_preview { ", preview" } else { "" }
        ))
        .checked(active)
        .position_in_set(index + 1, state.tabs().tabs().len())
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .pl(2.0)
        .pr(8.0)
        .gap(5.0)
        .items_center()
        .clip_rounded(0.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            // Clicking an already-active preview tab pins it permanently.
            if active && is_preview {
                crate::workbench_host::keep_preview_tab(
                    state,
                    &key,
                    slot,
                    &crate::dock::PaneTab::Document(id),
                );
            }
            state.route(&key, |state| {
                state.window.settings_panel.set_open(false);
                state.window.sub.active_surface = ActiveSurface::Document;
                state.activate(id);
            });
            tx.focus(EDITOR_KEY, false);
        })
        .on_secondary_press(move |s: &mut WorkbenchState, pos, _tx| {
            crate::workbench_host::open_tab_context_menu(
                s,
                &k_ctx,
                slot,
                crate::dock::PaneTab::Document(id),
                [pos.x, pos.y],
            );
        })
        .child(
            text(title)
                .font(title_font)
                .color(tc.label)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            el().key(tab_dirty_key(id))
                .size(5.0, 5.0)
                .shrink_by(0.0)
                .radius(3.0)
                .fill(if dirty {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                })
                .label(if dirty { "Unsaved" } else { "Saved" }),
        );
    let mut pill = row()
        .key(tab_item_key(id))
        .w(TAB_ITEM_WIDTH)
        .shrink_by(0.0)
        .h(25.0)
        .pl(4.0)
        .gap(2.0)
        .items_center()
        .radius(6.0)
        .clip_rounded(6.0)
        .motion(rune::Spring::NONE)
        .cursor(Cursor::Pointer)
        .fill(tc.fill)
        .hover(tc.hover)
        .on_middle_press(move |state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let _ = crate::workbench_host::request_dirty_guarded_action(
                state,
                &key,
                crate::workbench_host::PendingDirtyAction::CloseDocument(id),
                tx,
            );
        })
        .child(close_btn)
        .child(tab);
    if let Some((oy, blur, color)) = tc.shadow {
        pill = pill.shadow(oy, blur, color);
    }
    pill
}

fn surface_tab_view(
    state: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &crate::dock::PaneTab,
    active: bool,
    is_preview: bool,
    theme: WorkbenchTheme,
) -> El {
    let title = pane_tab_title(state, tab);
    let tc = theme.tab_chrome(active);
    let title_font = theme.tab_label_font(active, is_preview);
    let tab_act = tab.clone();
    let tab_cls = tab.clone();
    let tab_mid = tab.clone();
    let tab_ctx = tab.clone();
    let k_act = window_key.to_owned();
    let k_cls = window_key.to_owned();
    let k_mid = window_key.to_owned();
    let k_ctx = window_key.to_owned();
    let mut pill = row()
        .key(format!("surface-tab-{}", tab.tab_key()))
        .w(TAB_ITEM_WIDTH)
        .shrink_by(0.0)
        .h(25.0)
        .pl(4.0)
        .gap(2.0)
        .items_center()
        .radius(6.0)
        .clip_rounded(6.0)
        .motion(rune::Spring::NONE)
        .cursor(Cursor::Pointer)
        .fill(tc.fill)
        .hover(tc.hover)
        .on_middle_press(move |s: &mut WorkbenchState, tx| {
            crate::workbench_host::close_pane_tab_guarded(s, &k_mid, slot, &tab_mid, tx);
        })
        .child(
            row()
                .role("button")
                .label("Close tab")
                .focusable(true)
                .size(18.0, 18.0)
                .shrink_by(0.0)
                .center()
                .radius(4.0)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::close_pane_tab_guarded(s, &k_cls, slot, &tab_cls, tx);
                })
                .child(
                    rune::icon(&rune_kit::glyphs::CLOSE, 10.0)
                        .color(tc.close_icon)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .role("tab")
                .label(title.clone())
                .checked(active)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .pl(2.0)
                .pr(8.0)
                .items_center()
                .clip_rounded(0.0)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    if active && is_preview {
                        crate::workbench_host::keep_preview_tab(s, &k_act, slot, &tab_act);
                    }
                    crate::workbench_host::activate_pane_tab(s, &k_act, slot, &tab_act, tx);
                })
                .on_secondary_press(move |s: &mut WorkbenchState, pos, _tx| {
                    crate::workbench_host::open_tab_context_menu(
                        s,
                        &k_ctx,
                        slot,
                        tab_ctx.clone(),
                        [pos.x, pos.y],
                    );
                })
                .child(
                    text(title)
                        .font(title_font)
                        .color(tc.label)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    if let Some((oy, blur, color)) = tc.shadow {
        pill = pill.shadow(oy, blur, color);
    }
    pill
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn document_view(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let is_markdown = state
        .document_path(id)
        .is_none_or(pica_workspace::WorkspacePath::is_markdown);
    let is_focused_pane = pane_slot.is_none_or(|slot| slot == state.window.sub.dock.active_pane);
    let key_prefix = match pane_slot {
        Some(slot) if !is_focused_pane => format!("{}-", slot.key()),
        _ => String::new(),
    };
    let doc_pane = state.document_and_pane_in_slot(pane_slot, id);
    let projection = if is_markdown {
        doc_pane
            .map(|(_, pane, _)| pane.projection())
            .or_else(|| state.projection())
            .unwrap_or(ProjectionPolicy::RawSource)
    } else {
        ProjectionPolicy::RawSource
    };
    let block_count = doc_pane.map_or(0, |(doc, _, _)| doc.syntax().top_level_count());
    let is_virtualized = block_count > VIRTUALIZE_BLOCK_THRESHOLD;

    let body = if let Some((document, pane, pane_id)) = doc_pane {
        let rev = document.revision().get();
        let reveal: Vec<Range<BufferOffset>> = pane
            .selections()
            .iter()
            .map(|selection| selection.range())
            .chain(pane.marked_range())
            .collect();
        {
            let mut cache_map = state.window.snapshot_cache.borrow_mut();
            let cache_hit = cache_map.get(&pane_id).is_some_and(|c| {
                c.id == id
                    && c.revision == rev
                    && c.policy == projection
                    && c.reveal == reveal
                    && (is_virtualized || c.snapshot.is_some())
            });
            if !cache_hit {
                let prev_entry = cache_map.get(&pane_id);
                let prev_viewport = prev_entry
                    .filter(|c| c.id == id && c.policy == projection)
                    .map(|c| c.viewport.clone());
                let prev_doc_meta = prev_entry
                    .filter(|c| c.id == id && c.revision == rev)
                    .and_then(|c| c.doc_meta.borrow().clone());
                let viewport = ViewportProjection::new(
                    document.text(),
                    document.syntax(),
                    projection,
                    &reveal,
                    prev_viewport.as_ref(),
                );
                let snap = (!is_virtualized).then(|| snapshot(document, pane, projection));
                cache_map.insert(
                    pane_id,
                    CachedSnapshot {
                        id,
                        revision: rev,
                        policy: projection,
                        reveal,
                        snapshot: snap,
                        viewport,
                        block_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
                        doc_meta: std::cell::RefCell::new(prev_doc_meta),
                    },
                );
            }
        }
        if is_virtualized {
            virtualized_document(
                host,
                state,
                window_key,
                id,
                pane_slot,
                pane_id,
                is_focused_pane,
                &key_prefix,
                projection,
                theme,
                scale,
                overlays,
            )
        } else {
            let cache_map = state.window.snapshot_cache.borrow();
            let cached = cache_map
                .get(&pane_id)
                .unwrap_or_else(|| unreachable!("populated"));
            let snap = cached
                .snapshot
                .as_ref()
                .unwrap_or_else(|| unreachable!("non-virtual snapshot populated"));
            semantic_document(
                host,
                state,
                window_key,
                id,
                pane_slot,
                is_focused_pane,
                &key_prefix,
                snap,
                &cached.reveal,
                theme,
                scale,
                overlays,
            )
        }
    } else {
        text("This document session is unavailable. Reopen the file and try again.")
            .font(theme.ui)
            .color(theme.error)
            .wrap_anywhere()
    };

    let sidebar_w = if state.window.sub.sidebar_collapsed && !state.window.search_open {
        0.0
    } else {
        state.window.sub.sidebar_width
    };
    let inspector_w = if outline_inspector_visible(state.window) {
        state.window.outline_inspector_width
    } else {
        0.0
    };
    let total_main_w =
        (state.window.sub.viewport_width - 42.0 - sidebar_w - inspector_w).max(240.0);
    let main_w = state.window.sub.dock.slot_width(pane_slot, total_main_w);
    let horiz_pad = if main_w < 540.0 {
        22.0
    } else if main_w < 780.0 {
        36.0
    } else {
        52.0
    };

    let drop_key = window_key.to_owned();
    let editor_cursor = if is_focused_pane && state.window.mod_hovering_link {
        Cursor::Pointer
    } else {
        Cursor::Text
    };
    let mut editor = col()
        .key(if is_focused_pane {
            EDITOR_KEY.to_owned()
        } else {
            format!("{key_prefix}{EDITOR_KEY}")
        })
        .role("textbox")
        .label(format!(
            "Edit {path}. Keyboard editing; pointer clicks place the caret, dragging selects."
        ))
        .focusable(true)
        .w_full()
        .min_h(260.0)
        .fill(theme.paper)
        .cursor(editor_cursor)
        .focus_ring(0.0, 0.0, Color::TRANSPARENT)
        .on_drop_files(move |state: &mut WorkbenchState, paths, tx| {
            if let Some(slot) = pane_slot
                && let Some(w) = state.windows.get_mut(&drop_key)
                && w.sub.dock.active_pane != slot
            {
                w.sub.dock.active_pane = slot;
                crate::workbench_host::sync_active_surface_from_dock(w);
            }
            handle_editor_file_drop(state, &drop_key, paths, tx);
        });
    if is_focused_pane {
        editor = editor
            .autofocus()
            .on_focus_change(|state: &mut WorkbenchState, focused, tx| {
                let key = WorkbenchState::event_key(tx).to_owned();
                let clock = tx.clock();
                state.route(&key, |w| {
                    w.window.editor_focused = focused;
                    if focused {
                        w.touch_caret(clock);
                    } else {
                        w.ime_cancel();
                        let files = w.window.settings_panel.applied_settings().files;
                        let dirty_docs: Vec<DocumentId> = w
                            .workspace
                            .open_documents()
                            .filter_map(|(id, _)| {
                                w.workspace
                                    .document(id)
                                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                                    .then_some(id)
                            })
                            .collect();
                        let composing = w.window.composition_doc();
                        let eligible = w.window.sub.autosave.eligible_on_focus_change(
                            &files,
                            &dirty_docs,
                            composing,
                        );
                        for id in eligible {
                            let _ = w.window.sub.save_flow.start(w.workspace, id);
                        }
                    }
                });
            })
            .on_key(input::key::<WorkbenchState>);
    }
    let editor = editor.child(
        col()
            .w_full()
            .max_w(820.0)
            .self_center()
            .px(horiz_pad)
            .pt(32.0)
            // Generous typewriter bottom breathing room so writing at the end
            // of a document glides naturally instead of pinning against the bezel.
            .pb(240.0)
            .child(body),
    );

    let scroll_layout_key = window_key.to_owned();
    let scroll_y_cell = pane_slot
        .and_then(|slot| state.window.sub.dock.panes.get(&slot))
        .map_or_else(
            || state.window.editor_scroll_y.clone(),
            |p| p.scroll_y.clone(),
        );
    let scroll_rect_cell = pane_slot
        .and_then(|slot| state.window.sub.dock.panes.get(&slot))
        .map(|p| p.scroll_rect.clone());
    let active_scroll_cell = is_focused_pane.then(|| state.window.editor_scroll_y.clone());
    let scroll_tick_cell = state.window.scroll_tick.clone();
    let scroll_progress_live = is_focused_pane.then(|| state.window.scroll_progress_px.clone());
    let doc_key = format!("{key_prefix}document");
    let scroll_key = format!("{key_prefix}document-scroll");
    let scrollbar_key = format!("{key_prefix}document-scrollbar");
    let kit = theme.kit();
    let mut scroll_viewport = col()
        .key(scroll_key.clone())
        .role("region")
        .label(format!("Document: {path}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.paper)
        .scroll(ScrollSpec::default())
        .scroll_anchor()
        .scroll_margin(64.0)
        .scroll_edge_fade(18.0)
        .on_scroll_offset(move |pos| {
            let prev = scroll_y_cell.get();
            if (prev - pos.offset[1]).abs() > 0.5 {
                scroll_tick_cell.set(scroll_tick_cell.get().wrapping_add(1));
            }
            scroll_y_cell.set(pos.offset[1]);
            if let Some(ref active_cell) = active_scroll_cell {
                active_cell.set(pos.offset[1]);
            }
            if let Some(ref prog) = scroll_progress_live {
                let width_px = if pos.max[1] > 1.0 && pos.offset[1] > 0.5 {
                    (pos.offset[1] / pos.max[1]).clamp(0.0, 1.0) * pos.viewport[0]
                } else {
                    0.0
                };
                prog.set(width_px);
            }
        })
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            if let Some(ref cell) = scroll_rect_cell {
                cell.set(Some(rect));
            }
            if is_focused_pane && let Some(w) = s.windows.get_mut(&scroll_layout_key) {
                w.editor_scroll_rect = Some(rect);
            }
            // `view()` never reads `editor_scroll_rect` (only pointer/keyboard handlers do),
            // so layout changes during live sidebar dragging need zero `view()` commits.
            tx.live_only();
        });
    if is_focused_pane {
        scroll_viewport = scroll_viewport
            .on_any_press(crate::pointer::press::<WorkbenchState>)
            .on_pointer_move_local(crate::pointer::drag::<WorkbenchState>);
    } else if let Some(slot) = pane_slot {
        let press_wkey = window_key.to_owned();
        scroll_viewport =
            scroll_viewport.on_any_press(move |s: &mut WorkbenchState, btn, ev, tx| {
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if inside
                    && btn == rune::PointerButton::Primary
                    && let Some(w) = s.windows.get_mut(&press_wkey)
                    && w.sub.dock.active_pane != slot
                {
                    w.sub.dock.active_pane = slot;
                    crate::workbench_host::sync_active_surface_from_dock(w);
                }
                crate::pointer::press::<WorkbenchState>(s, btn, ev, tx);
            });
    }
    let scroll_viewport = scroll_viewport.child(editor);
    let mut doc_col = col()
        .key(doc_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.paper);
    if is_focused_pane {
        // Ultra-thin 2px reading progress hairline driven on GPU via Live<f32>
        // (width = 0 at top of doc or on short pages; zero view() rebuilds while scrolling).
        doc_col = doc_col.child(
            row()
                .key("reading-progress-track")
                .w_full()
                .h(2.0)
                .shrink_by(0.0)
                .child(
                    el().key("reading-progress-bar")
                        .h(2.0)
                        .live_width(&state.window.scroll_progress_px)
                        .fill(theme.accent.alpha(if theme.dark { 0.65 } else { 0.55 }))
                        .a11y_hidden(),
                ),
        );
    }
    if is_focused_pane && !host.app.inline_review.is_empty() {
        doc_col = doc_col.child(build_inline_review_bar(host, window_key, id, theme));
    }
    doc_col.child(
        scroll_viewport
            .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
            .key(scrollbar_key)
            .grow(1.0)
            .min_h(0.0),
    )
}

fn build_inline_review_bar(
    host: &WorkbenchState,
    window_key: &str,
    active_doc: DocumentId,
    theme: WorkbenchTheme,
) -> El {
    let summary = host
        .app
        .inline_review
        .summary(&host.workspace, Some(active_doc));
    let client_label = if summary.clients.is_empty() {
        "Agent".to_owned()
    } else if summary.clients.len() == 1 {
        summary.clients[0].clone()
    } else {
        format!("{} +{}", summary.clients[0], summary.clients.len() - 1)
    };
    let summary_text = if summary.total_files <= 1 {
        crate::i18n::text(
            "review.inline_summary_one_file",
            &[
                ("client".to_owned(), client_label),
                ("count".to_owned(), summary.total_hunks.to_string()),
            ],
            &format!("{} changes", summary.total_hunks),
        )
    } else {
        crate::i18n::text(
            "review.inline_summary_multi_file",
            &[
                ("client".to_owned(), client_label),
                ("files".to_owned(), summary.total_files.to_string()),
                ("count".to_owned(), summary.total_hunks.to_string()),
            ],
            &format!(
                "{} files · {} changes",
                summary.total_files, summary.total_hunks
            ),
        )
    };

    let mut left = row()
        .items_center()
        .gap(8.0)
        .child(el().size(6.0, 6.0).radius(3.0).fill(theme.accent))
        .child(
            text(summary_text)
                .font(TextStyle::new(12.0, 540.0).lh(16.0))
                .color(theme.ink),
        );
    if summary.total_files > 1 && summary.active_doc_hunks > 0 {
        let this_file = crate::i18n::text(
            "review.inline_this_file",
            &[("count".to_owned(), summary.active_doc_hunks.to_string())],
            &format!("This file: {}", summary.active_doc_hunks),
        );
        left = left.child(
            row()
                .h(20.0)
                .px(7.0)
                .center()
                .radius(4.0)
                .fill(theme.accent.alpha(if theme.dark { 0.16 } else { 0.12 }))
                .child(
                    text(this_file)
                        .font(TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(theme.accent),
                ),
        );
    }

    let prev_wkey = window_key.to_owned();
    let next_wkey = window_key.to_owned();
    let active_mode = host.app.inline_review.view_mode();
    let mut mode_switcher = row()
        .key("agent-inline-mode-group")
        .role("radiogroup")
        .label("Diff view mode")
        .items_center()
        .padding(2.0)
        .gap(2.0)
        .radius(5.0)
        .fill(theme.canvas);
    for (mode, slug, label_key) in [
        (
            crate::agent_inline_review::InlineDiffViewMode::Inline,
            "inline",
            "review.inline_mode_inline",
        ),
        (
            crate::agent_inline_review::InlineDiffViewMode::Split,
            "split",
            "review.inline_mode_split",
        ),
        (
            crate::agent_inline_review::InlineDiffViewMode::Clean,
            "clean",
            "review.inline_mode_clean",
        ),
    ] {
        let selected = active_mode == mode;
        let label = crate::i18n::tr(label_key);
        let mode_wkey = window_key.to_owned();
        mode_switcher = mode_switcher.child(
            row()
                .key(format!("agent-inline-mode-{slug}"))
                .role("radio")
                .label(label.clone())
                .checked(selected)
                .focusable(true)
                .h(20.0)
                .px(7.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.raised
                } else {
                    Color::TRANSPARENT
                })
                .hover(if selected { theme.raised } else { theme.hover })
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::inline_review_set_mode_and_center(
                        s, &mode_wkey, mode, tx,
                    );
                })
                .child(
                    text(label)
                        .font(TextStyle::new(11.0, if selected { 540.0 } else { 440.0 }).lh(14.0))
                        .color(if selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    let mut actions = row()
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .child(mode_switcher)
        .child(
            row()
                .key("agent-inline-prev")
                .role("button")
                .label(crate::i18n::tr("review.inline_prev"))
                .focusable(true)
                .size(24.0, 22.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .hover(theme.active_tab)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::inline_review_navigate(s, &prev_wkey, false, tx);
                })
                .child(
                    text("↑")
                        .font(TextStyle::new(12.0, 520.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("agent-inline-next")
                .role("button")
                .label(crate::i18n::tr("review.inline_next"))
                .focusable(true)
                .size(24.0, 22.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .hover(theme.active_tab)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::inline_review_navigate(s, &next_wkey, true, tx);
                })
                .child(
                    text("↓")
                        .font(TextStyle::new(12.0, 520.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        );

    if summary.total_files > 1 && summary.active_doc_hunks > 0 {
        let keep_file_label = crate::i18n::tr("review.inline_keep_file");
        actions = actions.child(
            row()
                .key("agent-inline-keep-file")
                .role("button")
                .label(keep_file_label.clone())
                .focusable(true)
                .h(22.0)
                .px(9.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .hover(theme.active_tab)
                .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                    crate::workbench_host::inline_review_keep_file(s, active_doc);
                })
                .child(
                    text(keep_file_label)
                        .font(TextStyle::new(11.5, 500.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        );
    }

    let revert_all_label = crate::i18n::tr("review.inline_revert_all");
    let keep_all_label = crate::i18n::tr("review.inline_keep_all");
    actions = actions
        .child(
            row()
                .key("agent-inline-revert-all")
                .role("button")
                .label(revert_all_label.clone())
                .focusable(true)
                .h(22.0)
                .px(10.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.error.alpha(if theme.dark { 0.16 } else { 0.10 }))
                .hover(theme.error.alpha(if theme.dark { 0.24 } else { 0.16 }))
                .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                    let _ = crate::workbench_host::inline_review_revert_all(s);
                })
                .child(
                    text(revert_all_label)
                        .font(TextStyle::new(11.5, 520.0).lh(14.0))
                        .color(theme.error)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("agent-inline-keep-all")
                .role("button")
                .label(keep_all_label.clone())
                .focusable(true)
                .h(22.0)
                .px(10.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.accent)
                .hover(theme.accent.alpha(0.88))
                .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                    crate::workbench_host::inline_review_keep_all(s);
                })
                .child(
                    text(keep_all_label)
                        .font(TextStyle::new(11.5, 560.0).lh(14.0))
                        .color(theme.kit().c.text_contrast)
                        .a11y_hidden(),
                ),
        );

    row()
        .key("agent-inline-review-bar")
        .role("region")
        .label("Agent changes review")
        .w_full()
        .min_h(36.0)
        .px(16.0)
        .py(6.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .fill(theme.accent.alpha(if theme.dark { 0.09 } else { 0.06 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.accent.alpha(0.24))
        .child(left)
        .child(actions)
}

pub(crate) fn projection_control(
    window_key: &str,
    pane_slot: Option<crate::dock::PaneSlotId>,
    key_prefix: &str,
    projection: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    row()
        .key(format!("{key_prefix}projection-control"))
        .role("group")
        .label("Document projection")
        .padding(2.0)
        .gap(2.0)
        .radius(6.5)
        .fill(theme.canvas)
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-raw"),
            crate::i18n::tr("settings.markdown_view_source"),
            ProjectionPolicy::RawSource,
            projection,
            theme,
        ))
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-live"),
            crate::i18n::tr("settings.markdown_view_live"),
            ProjectionPolicy::LiveWysiwyg,
            projection,
            theme,
        ))
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-reading"),
            crate::i18n::tr("settings.markdown_view_reading"),
            ProjectionPolicy::Reading,
            projection,
            theme,
        ))
}

#[allow(clippy::too_many_arguments)]
fn projection_button(
    window_key: &str,
    pane_slot: Option<crate::dock::PaneSlotId>,
    key: String,
    label: String,
    policy: ProjectionPolicy,
    current: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    let active = policy == current;
    let is_reading = policy.is_read_only();
    let wkey = window_key.to_owned();
    let mut btn = row()
        .key(key)
        .role("button")
        .label(if active {
            format!("{label}, selected")
        } else {
            format!("Show {label}")
        })
        .checked(active)
        .focusable(true)
        .h(22.0)
        .px(if is_reading { 7.5 } else { 8.0 })
        .gap(3.5)
        .center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .fill(if active {
            if is_reading {
                theme.accent.alpha(if theme.dark { 0.18 } else { 0.12 })
            } else {
                theme.raised
            }
        } else {
            Color::TRANSPARENT
        })
        .hover(if active {
            if is_reading {
                theme.accent.alpha(if theme.dark { 0.22 } else { 0.16 })
            } else {
                theme.raised
            }
        } else {
            theme.hover
        })
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            if let Some(slot) = pane_slot
                && let Some(w) = state.windows.get_mut(&wkey)
                && w.sub.dock.active_pane != slot
            {
                w.sub.dock.active_pane = slot;
                crate::workbench_host::sync_active_surface_from_dock(w);
            }
            state.route(&key, |state| {
                state.set_projection(policy);
            });
            crate::workbench_host::mark_session_dirty(state, &key);
        });
    if is_reading {
        btn = btn.child(
            rune::icon(&rune_kit::glyphs::EYE, 11.5)
                .color(if active { theme.accent } else { theme.muted })
                .a11y_hidden(),
        );
    }
    btn = btn.child(
        text(label)
            .font(if active {
                TextStyle::new(12.0, 520.0).lh(16.0)
            } else {
                TextStyle::new(12.0, 420.0).lh(16.0)
            })
            .color(if active {
                if is_reading { theme.accent } else { theme.ink }
            } else {
                theme.muted
            })
            .a11y_hidden(),
    );
    if active {
        btn = btn.box_shadow(Shadow {
            x: 0.0,
            y: 1.0,
            blur: 2.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if theme.dark { 0.28 } else { 0.08 }),
            inset: false,
        });
    }
    btn
}

/// Precomputed per-frame rendering context shared between `semantic_document`
/// and `virtualized_document` so large (> 64 block) documents keep 100% of
/// highlights, containers, rich islands, and diagnostics while staying O(visible).
struct BlockRenderCtx<'a> {
    host: &'a WorkbenchState,
    state: &'a WindowView<'a>,
    window_key: &'a str,
    id: DocumentId,
    document: &'a pica_editor::DocumentSession,
    pane: &'a pica_editor::PaneState,
    policy: ProjectionPolicy,
    is_live: bool,
    reveal: &'a [Range<BufferOffset>],
    theme: WorkbenchTheme,
    sheet: DocumentStyleSheet,
    scale: f32,
    typography: &'a pica_settings::TypographySettings,
    caret_buffer: BufferOffset,
    caret: CaretDisplay,
    selection_buffer: Range<BufferOffset>,
    preedit: Option<&'a str>,
    find_matches: &'a [(Range<BufferOffset>, bool)],
    agent_ranges: &'a [Range<BufferOffset>],
    inline_hunks: &'a [crate::agent_inline_review::InlineHunkSnapshot],
    glossary: &'a pica_markdown::GlossaryIndex,
    math_block_numbers: &'a std::collections::BTreeMap<usize, String>,
    active_diags: &'a [crate::problems::ProblemRow],
    doc_path: Option<&'a pica_workspace::WorkspacePath>,
    doc_rel: &'a str,
    note_media_enabled: bool,
    frontmatter_card_shown: bool,
    math_enabled: bool,
    mermaid_enabled: bool,
    highlight_enabled: bool,
    table_ops_enabled: bool,
    avail_width: f32,
    key_prefix: &'a str,
}

/// Owned document-level rendering metadata computed ONCE per frame and shared
/// via `Rc` across every virtualized row built during that frame.
struct SharedDocMeta {
    typography: pica_settings::TypographySettings,
    sheet: DocumentStyleSheet,
    caret_buffer: BufferOffset,
    selection_buffer: Range<BufferOffset>,
    find_matches: Vec<(Range<BufferOffset>, bool)>,
    agent_ranges: Vec<Range<BufferOffset>>,
    inline_hunks: Vec<crate::agent_inline_review::InlineHunkSnapshot>,
    glossary: std::rc::Rc<pica_markdown::GlossaryIndex>,
    glossary_sig: u64,
    math_block_numbers: std::rc::Rc<std::collections::BTreeMap<usize, String>>,
    math_num_sig: u64,
    doc_path: Option<pica_workspace::WorkspacePath>,
    doc_rel: String,
    note_media_enabled: bool,
    frontmatter_card_shown: bool,
    math_enabled: bool,
    mermaid_enabled: bool,
    highlight_enabled: bool,
    table_ops_enabled: bool,
    avail_width: f32,
    theme_epoch: u64,
    math_epoch: u64,
    highlight_epoch: u64,
    find_sig: u64,
    agent_sig: u64,
    inline_review_gen: u64,
}

impl SharedDocMeta {
    #[allow(clippy::too_many_arguments)]
    fn build(
        host: &WorkbenchState,
        state: &WindowView<'_>,
        id: DocumentId,
        pane_slot: Option<crate::dock::PaneSlotId>,
        document: &pica_editor::DocumentSession,
        pane: &pica_editor::PaneState,
        policy: ProjectionPolicy,
        reveal: &[Range<BufferOffset>],
    ) -> Self {
        let applied = state.window.settings_panel.applied_settings();
        let plugins = &applied.plugins;
        let is_live = policy.is_rendered();
        let is_read_only = policy.is_read_only();
        let typography = crate::settings_host::applied_typography(state);
        let sheet =
            crate::settings_host::applied_stylesheet(state, state.window.last_system_dark.get());

        let selection = pane.selections().primary();
        let caret_buffer = pane
            .marked_range()
            .as_ref()
            .map_or(selection.head, |range| range.start);
        let selection_buffer = selection.range();

        let find_matches: Vec<(Range<BufferOffset>, bool)> = {
            let find = pane.find();
            let active_idx = find.active();
            find.matches()
                .iter()
                .enumerate()
                .map(|(i, m)| (m.clone(), active_idx == Some(i)))
                .collect()
        };
        let inline_hunks = host.app.inline_review.snapshots_for_doc(id, document);
        let inline_review_gen = host.app.inline_review.generation();
        let ws_glossary = &state.window.sub.workspace_glossary;
        let pane_id_opt = state.window.pane_id_for_slot(pane_slot, id);
        let rev_u64 = document.revision().get();
        let cached_meta = pane_id_opt.and_then(|pid| {
            let map = state.window.snapshot_cache.borrow();
            let entry = map
                .get(&pid)
                .filter(|c| c.id == id && c.revision == rev_u64)?;
            let existing = entry
                .doc_meta
                .borrow()
                .as_ref()
                .filter(|m| m.ws_glossary_len == ws_glossary.len())
                .cloned();
            if existing.is_some() {
                return existing;
            }
            if !is_live {
                return None;
            }
            let glossary = pica_markdown::GlossaryIndex::extract(
                document.syntax(),
                document.text(),
                ws_glossary,
            );
            let mut g_sig: u64 = 0xcbf2_9ce4_8422_2325;
            for e in &glossary.entries {
                g_sig ^= fast_hash_bytes(e.term.as_bytes());
                g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
                g_sig ^= fast_hash_bytes(e.definition.as_bytes());
                g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
            }
            for (fid, f) in &glossary.footnotes {
                g_sig ^= fast_hash_bytes(fid.as_bytes());
                g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
                g_sig ^= fast_hash_bytes(f.body_markdown.as_bytes());
                g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
            }
            let math_nums = collect_math_block_numbers(document.text(), document.syntax());
            let mut m_sig = math_nums.len() as u64;
            for (k, v) in &math_nums {
                m_sig = m_sig.wrapping_mul(0x0100_0000_01b3).wrapping_add(*k as u64);
                m_sig ^= fast_hash_bytes(v.as_bytes());
            }
            let built = crate::state::CachedDocMetadata {
                ws_glossary_len: ws_glossary.len(),
                glossary: std::rc::Rc::new(glossary),
                glossary_base_sig: g_sig,
                math_block_numbers: std::rc::Rc::new(math_nums),
                math_num_sig: m_sig,
            };
            *entry.doc_meta.borrow_mut() = Some(built.clone());
            Some(built)
        });
        let (glossary, mut glossary_sig, math_block_numbers, math_num_sig) = if is_live {
            if let Some(m) = cached_meta {
                let (mb, ms) = if plugins.enabled(plugin_ids::MATH_PREVIEW) {
                    (m.math_block_numbers, m.math_num_sig)
                } else {
                    (std::rc::Rc::new(std::collections::BTreeMap::new()), 0)
                };
                (m.glossary, m.glossary_base_sig, mb, ms)
            } else {
                let g = pica_markdown::GlossaryIndex::extract(
                    document.syntax(),
                    document.text(),
                    ws_glossary,
                );
                let g_sig = (g.entries.len() as u64) * 1009 + (g.footnotes.len() as u64) * 31;
                let mb = if plugins.enabled(plugin_ids::MATH_PREVIEW) {
                    collect_math_block_numbers(document.text(), document.syntax())
                } else {
                    std::collections::BTreeMap::new()
                };
                let mut m_sig = mb.len() as u64;
                for (k, v) in &mb {
                    m_sig = m_sig.wrapping_mul(0x0100_0000_01b3).wrapping_add(*k as u64);
                    m_sig ^= fast_hash_bytes(v.as_bytes());
                }
                (std::rc::Rc::new(g), g_sig, std::rc::Rc::new(mb), m_sig)
            }
        } else {
            (
                std::rc::Rc::new(pica_markdown::GlossaryIndex::default()),
                0,
                std::rc::Rc::new(std::collections::BTreeMap::new()),
                0,
            )
        };
        for &(doc_id, blk_idx) in &state.window.sub.expanded_glossary_blocks {
            if doc_id == id {
                glossary_sig ^= (blk_idx as u64).wrapping_add(1);
                glossary_sig = glossary_sig.wrapping_mul(0x0100_0000_01b3);
            }
        }
        let mut agent_ranges: Vec<Range<BufferOffset>> = state
            .window
            .sub
            .agent_decorations
            .snapshots_for_doc(id, document)
            .into_iter()
            .map(|snap| snap.range)
            .collect();
        for hunk in &inline_hunks {
            if !hunk.range.is_empty() {
                agent_ranges.push(hunk.range.clone());
            }
        }

        let doc_path = state.document_path(id).cloned();
        let doc_rel = doc_path.as_ref().map_or("", |p| p.as_str()).to_owned();

        let first_block_range = document.syntax().top_level_range(0);
        let frontmatter_card_shown = is_live
            && plugins.enabled(plugin_ids::WORKSPACE_TOOLS)
            && (is_read_only
                || !first_block_range
                    .as_ref()
                    .is_some_and(|r| range_touches_reveal(r, reveal)));

        let mut find_sig: u64 = 0xcbf2_9ce4_8422_2325 ^ (find_matches.len() as u64);
        for (r, is_active) in &find_matches {
            find_sig ^= (r.start.get() as u64)
                .wrapping_shl(16)
                .wrapping_add(r.end.get() as u64)
                ^ if *is_active { 0x9e37_79b9_7f4a_7c15 } else { 0 };
            find_sig = find_sig.wrapping_mul(0x0100_0000_01b3);
        }
        let mut agent_sig: u64 = 0xcbf2_9ce4_8422_2325 ^ (agent_ranges.len() as u64);
        for r in &agent_ranges {
            agent_sig ^= (r.start.get() as u64)
                .wrapping_shl(16)
                .wrapping_add(r.end.get() as u64);
            agent_sig = agent_sig.wrapping_mul(0x0100_0000_01b3);
        }
        let sidebar_w = if state.window.sub.sidebar_collapsed && !state.window.search_open {
            0.0
        } else {
            state.window.sub.sidebar_width
        };
        let inspector_w = if outline_inspector_visible(state.window) {
            state.window.outline_inspector_width
        } else {
            0.0
        };
        let total_main_w =
            (state.window.sub.viewport_width - 42.0 - sidebar_w - inspector_w).max(240.0);
        let pane_w = state.window.sub.dock.slot_width(pane_slot, total_main_w);
        let horiz_pad = if pane_w < 540.0 {
            22.0
        } else if pane_w < 780.0 {
            36.0
        } else {
            52.0
        };
        Self {
            typography,
            sheet,
            caret_buffer,
            selection_buffer,
            find_matches,
            agent_ranges,
            inline_hunks,
            glossary,
            glossary_sig,
            math_block_numbers,
            math_num_sig,
            doc_path,
            doc_rel,
            note_media_enabled: is_live && plugins.enabled(plugin_ids::NOTE_MEDIA),
            frontmatter_card_shown,
            math_enabled: is_live && plugins.enabled(plugin_ids::MATH_PREVIEW),
            mermaid_enabled: is_live && plugins.enabled(plugin_ids::MERMAID),
            highlight_enabled: crate::plugins::syntax_highlighting_active(plugins),
            table_ops_enabled: !is_read_only && plugins.enabled(plugin_ids::TABLE_OPERATIONS),
            avail_width: (pane_w - horiz_pad * 2.0).clamp(160.0, 760.0),
            theme_epoch: state.window.sub.theme_epoch,
            math_epoch: host.app.islands.math.ready_epoch(),
            highlight_epoch: host.app.islands.highlight.ready_epoch(),
            find_sig,
            agent_sig,
            inline_review_gen,
        }
    }
}

impl<'a> BlockRenderCtx<'a> {
    #[allow(clippy::too_many_arguments)]
    fn from_shared(
        host: &'a WorkbenchState,
        state: &'a WindowView<'a>,
        window_key: &'a str,
        id: DocumentId,
        document: &'a pica_editor::DocumentSession,
        pane: &'a pica_editor::PaneState,
        is_focused_pane: bool,
        key_prefix: &'a str,
        policy: ProjectionPolicy,
        reveal: &'a [Range<BufferOffset>],
        theme: WorkbenchTheme,
        scale: f32,
        shared: &'a SharedDocMeta,
    ) -> Self {
        let active_diags = if state
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_ids::MARKDOWN_CHECKS)
        {
            state.window.sub.problems.active_rows()
        } else {
            &[]
        };
        let caret = CaretDisplay::from_window(
            is_focused_pane && !policy.is_read_only(),
            state.window,
            theme,
        );
        let preedit = if is_focused_pane && !policy.is_read_only() {
            state.composition_text()
        } else {
            None
        };
        Self {
            host,
            state,
            window_key,
            id,
            document,
            pane,
            policy,
            is_live: policy.is_rendered(),
            reveal,
            theme,
            sheet: shared.sheet,
            scale,
            typography: &shared.typography,
            caret_buffer: shared.caret_buffer,
            caret,
            selection_buffer: shared.selection_buffer.clone(),
            preedit,
            find_matches: &shared.find_matches,
            agent_ranges: &shared.agent_ranges,
            inline_hunks: &shared.inline_hunks,
            glossary: &shared.glossary,
            math_block_numbers: &shared.math_block_numbers,
            active_diags,
            doc_path: shared.doc_path.as_ref(),
            doc_rel: &shared.doc_rel,
            note_media_enabled: shared.note_media_enabled,
            frontmatter_card_shown: shared.frontmatter_card_shown,
            math_enabled: shared.math_enabled,
            mermaid_enabled: shared.mermaid_enabled,
            highlight_enabled: shared.highlight_enabled,
            table_ops_enabled: shared.table_ops_enabled,
            avail_width: shared.avail_width,
            key_prefix,
        }
    }
}

fn build_frontmatter_card(
    document: &pica_editor::DocumentSession,
    theme: WorkbenchTheme,
) -> Option<El> {
    frontmatter_island_view::<WorkbenchState>(
        document,
        theme,
        move |s, draft, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            s.route(&k, |w| {
                if w.is_read_only() {
                    return;
                }
                if let Some(doc_id) = w.active_document()
                    && let Some(pane_id) = w.window.active_pane_id(doc_id)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                {
                    match set_frontmatter_draft(doc, Some(pane_id), draft) {
                        Ok(true) => w.note_document_mutated(doc_id),
                        Ok(false) => {}
                        Err(err) => {
                            let msg = err.user_message();
                            w.window.status = Some(msg.clone());
                            w.window.sub.toasts.push_error(msg, clock, Some(tx));
                        }
                    }
                }
            });
        },
        move |s, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
            });
            tx.focus(EDITOR_KEY, false);
        },
    )
}

fn toggle_definition_popover(
    slot: &mut Option<crate::definitions::DefinitionPopover>,
    popover: crate::definitions::DefinitionPopover,
) {
    if slot
        .as_ref()
        .is_some_and(|existing| existing.anchor_key == popover.anchor_key)
    {
        *slot = None;
    } else {
        *slot = Some(popover);
    }
}

fn make_table_callbacks(window_key: &str) -> TableCallbacks<WorkbenchState> {
    let wkey_t1 = window_key.to_owned();
    let wkey_t2 = window_key.to_owned();
    let wkey_t3 = window_key.to_owned();
    let wkey_t4 = window_key.to_owned();
    let wkey_def = window_key.to_owned();
    TableCallbacks::<WorkbenchState> {
        on_cell_click: Rc::new(move |s, table_range, r, c, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            s.route(&k, |w| {
                if w.is_read_only() {
                    return;
                }
                w.touch_caret(clock);
                if let Some(doc_id) = w.active_document()
                    && let Some(pane_id) = w.window.active_pane_id(doc_id)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                {
                    let before_rev = doc.revision();
                    if matches!(
                        enter_table_cell(doc, pane_id, table_range.start, r, c),
                        Ok(true)
                    ) {
                        let changed = w
                            .workspace
                            .document(doc_id)
                            .is_some_and(|d| d.revision() != before_rev);
                        if changed {
                            w.note_document_mutated(doc_id);
                        } else {
                            w.sync_table_menu(doc_id);
                        }
                    }
                }
            });
            tx.focus(EDITOR_KEY, false);
        }),
        on_toggle_menu: Rc::new(move |s, range, cell, _| {
            if let Some(w) = s.windows.get_mut(&wkey_t1) {
                w.sub.table_menu.toggle_for(range, cell);
            }
        }),
        on_close_menu: Rc::new(move |s, _| {
            if let Some(w) = s.windows.get_mut(&wkey_t2) {
                w.sub.table_menu.close();
            }
        }),
        on_hover_op: Rc::new(move |s, op, tx| {
            if let Some(w) = s.windows.get_mut(&wkey_t3) {
                if w.sub.table_menu.hovered_op == op {
                    tx.live_only();
                    return;
                }
                w.sub.table_menu.hovered_op = op;
            }
        }),
        on_apply_op: Rc::new(move |s, range, op, tx| {
            if let Some(w) = s.windows.get_mut(&wkey_t4) {
                w.sub.table_menu.close();
            }
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                if w.is_read_only() {
                    return;
                }
                if let Some(doc_id) = w.active_document()
                    && let Some(pane_id) = w.window.active_pane_id(doc_id)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                    && apply_table_op_at(doc, pane_id, range.start, &op).is_ok()
                {
                    w.note_document_mutated(doc_id);
                }
            });
        }),
        on_open_definition: Some(Rc::new(move |s, pop, _| {
            if let Some(w) = s.windows.get_mut(&wkey_def) {
                toggle_definition_popover(&mut w.sub.definition_popover, pop);
            }
        })),
    }
}

fn trailing_caret_element(
    key_prefix: &str,
    preedit: Option<&str>,
    caret: CaretDisplay,
    theme: WorkbenchTheme,
) -> El {
    let spans = preedit
        .filter(|text| !text.is_empty())
        .map(|text| {
            vec![
                Span::new(0, text.len())
                    .color(theme.preedit)
                    .underline(theme.preedit),
            ]
        })
        .unwrap_or_default();
    let mut el = text(preedit.unwrap_or(""))
        .key(format!("{key_prefix}document-trailing-caret"))
        .font(theme.source)
        .color(theme.ink)
        .w_full()
        .wrap_anywhere()
        .spans(spans);
    if let CaretDisplay::Visible {
        blink_on,
        live_fill,
        onscreen,
    } = caret
    {
        let (slot, bar) = caret_slot(theme, theme.source, blink_on, &live_fill, onscreen);
        el = el.inline(0, slot, bar);
    }
    el
}

/// Virtualized projection via `El::virtual_rows` for large documents (> 64 top-level blocks).
/// Uses the exact same `render_semantic_block` pipeline as `semantic_document` so large
/// documents retain every highlight, container, rich island, and diagnostic while staying O(visible).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn virtualized_document(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    pane_id: pica_editor::PaneId,
    is_focused_pane: bool,
    key_prefix: &str,
    policy: ProjectionPolicy,
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let Some((document, pane, _)) = state.document_and_pane_in_slot(pane_slot, id) else {
        return text("Document unavailable").color(theme.error);
    };
    let block_count = document.syntax().top_level_count();
    let revision = document.revision().get();
    let applied = state.window.settings_panel.applied_settings();
    let plugins = &applied.plugins;
    let is_live = policy.is_rendered();

    // Build shared document-level metadata ONCE per frame instead of once per virtual row.
    let (shared_meta, needs_trailing_caret) = {
        let cache = state.window.snapshot_cache.borrow();
        let cached = cache
            .get(&pane_id)
            .unwrap_or_else(|| unreachable!("populated"));
        let shared = Rc::new(SharedDocMeta::build(
            host,
            state,
            id,
            pane_slot,
            document,
            pane,
            policy,
            &cached.reveal,
        ));
        let trailing = if block_count == 0 {
            true
        } else {
            let last_range = document.syntax().top_level_range(block_count - 1);
            match last_range {
                Some(r) => {
                    shared.caret_buffer > r.end
                        || (shared.caret_buffer == r.end && r.end < document.text().end())
                }
                None => true,
            }
        };
        (shared, trailing)
    };

    let est_h = shared_meta.sheet.virtual_row_height_estimate();
    let wkey_build = window_key.to_owned();
    let pfx_key = key_prefix.to_owned();
    let pfx_build = key_prefix.to_owned();
    let doc_key_id = document_key(id);

    // Mount open TableMenu popup in top-level overlays for virtualized documents.
    if is_live
        && plugins.enabled(plugin_ids::TABLE_OPERATIONS)
        && state.window.sub.table_menu.open
        && let Some(range) = &state.window.sub.table_menu.table_range
        && let Some(table_view) = TableView::at(document.syntax(), range.start)
    {
        let block_idx = document.syntax().top_level_index_at(range.start);
        let cache = state.window.snapshot_cache.borrow();
        let runs: Vec<pica_editor::Run> = block_idx
            .and_then(|idx| {
                cache
                    .get(&pane_id)
                    .and_then(|c| block_snapshot_projected(document, &c.viewport, idx))
            })
            .and_then(|b| {
                b.leaves
                    .into_iter()
                    .find(|l| matches!(l.kind, LeafKind::Table))
            })
            .map(|l| {
                l.runs
                    .into_iter()
                    .map(|r| pica_editor::Run {
                        range: r.range,
                        style: r.style,
                        class: r.class,
                        link: r.link,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let model =
            TableModel::from_table(document.text(), &table_view, &runs, document.revision());
        let cbs = make_table_callbacks(window_key);
        mount_active_table_menu_overlay(
            &model,
            &state.window.sub.table_menu,
            theme,
            &cbs,
            overlays,
        );
    }

    let total_rows = block_count + usize::from(needs_trailing_caret);
    let mut stack = col()
        .key(format!("{key_prefix}document-virtual-stack"))
        .w_full();
    if shared_meta.frontmatter_card_shown
        && let Some(card) = build_frontmatter_card(document, theme)
    {
        stack = stack.child(
            col()
                .key(format!("{key_prefix}document-frontmatter-card"))
                .w_full()
                .pb(shared_meta.typography.paragraph_spacing.max(0.0))
                .child(card),
        );
    }

    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(pane.selections().primary().head, |range| range.start);
    let caret_block_idx = if needs_trailing_caret {
        Some(block_count)
    } else {
        document.syntax().top_level_index_at(caret_buffer)
    };
    if is_focused_pane
        && is_live
        && !policy.is_read_only()
        && shared_meta.math_enabled
        && let Some(blk_idx) = caret_block_idx
        && blk_idx < block_count
    {
        let cache = state.window.snapshot_cache.borrow();
        let blk = cache
            .get(&pane_id)
            .and_then(|c| block_snapshot_projected(document, &c.viewport, blk_idx));
        drop(cache);
        if let Some(blk) = blk {
            let ctx = BlockRenderCtx::from_shared(
                host,
                state,
                window_key,
                id,
                document,
                pane,
                is_focused_pane,
                key_prefix,
                policy,
                &[],
                theme,
                scale,
                &shared_meta,
            );
            for leaf in &blk.leaves {
                let is_here = caret_buffer >= leaf.range.start && caret_buffer <= leaf.range.end;
                if is_here && let Some(preview) = build_live_math_edit_preview(&ctx, blk_idx, leaf)
                {
                    let anchor_k = format!(
                        "{key_prefix}{}",
                        crate::document::indexed_leaf_key(blk_idx, leaf.index)
                    );
                    overlays.push(
                        crate::theme::frosted_surface(preview, theme, 8.0)
                            .anchored_fit(anchor_k, rune::Side::Bottom, rune::Align::Start, 6.0)
                            .anchored_margin(8.0),
                    );
                    break;
                }
            }
        }
    }
    let wkey_vis = window_key.to_owned();
    let shared_meta_vis = shared_meta.sheet;
    let shared_for_build = Rc::clone(&shared_meta);
    let math_prefetch_enabled = is_live && shared_meta.math_enabled;

    let wkey_est = window_key.to_owned();
    let est_avail_w = shared_meta.avail_width;
    let est_sheet = shared_meta.sheet;
    let est_width_bucket = (est_avail_w / 16.0).round() as i32;
    let est_version = (id, revision, est_width_bucket, shared_meta.theme_epoch);
    let rows_version = (id, block_count, needs_trailing_caret);

    stack.child(
        col()
            .key(format!("{key_prefix}document-virtual-blocks"))
            .w_full()
            .growth(rune::GrowthSpec::default())
            .whole_rows()
            // 1.5-viewport overscan + 0.85-viewport edge threshold balances silky
            // continuous scrolling with low layout-node footprint on tight typography.
            .virtual_overscan(1.5, 0.85)
            .virtual_rows_version(rows_version)
            .virtual_row_estimates_version(est_version)
            .virtual_row_estimates(move |s: &WorkbenchState, index: usize| {
                if index >= block_count {
                    return Some(est_sheet.paragraph.font.line_px() + 12.0);
                }
                let wv = s.view(Some(&wkey_est))?;
                let (doc, _, _) = wv.document_and_pane_in_slot(pane_slot, id)?;
                Some(estimate_virtual_block_height(
                    doc,
                    index,
                    est_avail_w,
                    &est_sheet,
                ))
            })
            .on_visible_rows(move |s: &mut WorkbenchState, range| {
                if is_focused_pane
                    && let Some(w) = s.windows.get(&wkey_vis)
                    && let Some(cb) = caret_block_idx
                    && !range.contains(&cb)
                {
                    w.caret_onscreen.set(false);
                }
                if math_prefetch_enabled && let Some(w) = s.windows.get_mut(&wkey_vis) {
                    let prev_start = w.sub.last_visible_row_start;
                    w.sub.last_visible_row_start = range.start;
                    let bucket = range.start / 8;
                    let prefetch_key = (id, revision, bucket);
                    if w.sub.last_math_prefetch != Some(prefetch_key) {
                        w.sub.last_math_prefetch = Some(prefetch_key);
                        if let Some(doc) = s.workspace.document(id) {
                            let total = doc.syntax().top_level_count();
                            let scrolling_up = range.start < prev_start;
                            let ahead_range = if scrolling_up {
                                range.start.saturating_sub(64).min(total)..range.end.min(total)
                            } else {
                                range.start.min(total)..range.end.saturating_add(64).min(total)
                            };
                            if ahead_range.start < ahead_range.end {
                                s.app.islands.math.schedule_cst_prefetch(
                                    doc.text().clone(),
                                    doc.syntax().clone(),
                                    ahead_range,
                                    theme,
                                    shared_meta_vis,
                                    scale,
                                    crate::rich_islands::MathPriority::Prefetch,
                                    crate::rich_islands::MAX_VIEWPORT_PREFETCH_KEYS,
                                    scrolling_up,
                                );
                            }
                        }
                    }
                }
                false
            })
            .virtual_rows(
                total_rows,
                est_h,
                move |_: &WorkbenchState, index: usize| {
                    if index == block_count {
                        Cow::Owned(format!("{pfx_key}document-trailing-caret-row"))
                    } else {
                        Cow::Owned(format!("{pfx_key}vrow-{doc_key_id}-{index}"))
                    }
                },
                move |s: &WorkbenchState, index: usize| {
                    let Some(wv) = s.view(Some(&wkey_build)) else {
                        return col().w_full();
                    };
                    if index == block_count {
                        let caret = CaretDisplay::from_window(is_focused_pane, wv.window, theme);
                        return trailing_caret_element(
                            &pfx_build,
                            if is_focused_pane {
                                wv.composition_text()
                            } else {
                                None
                            },
                            caret,
                            theme,
                        );
                    }
                    let Some((doc, pane, pid)) = wv.document_and_pane_in_slot(pane_slot, id) else {
                        return col().w_full();
                    };
                    let cache = wv.window.snapshot_cache.borrow();
                    let Some(cached) = cache
                        .get(&pid)
                        .filter(|c| c.id == id && c.revision == revision)
                    else {
                        return col().w_full();
                    };
                    let Some(top_range) = doc.syntax().top_level_range(index) else {
                        return col().w_full();
                    };
                    let prev_buf_end = if index == 0 {
                        BufferOffset::ZERO
                    } else {
                        doc.syntax()
                            .top_level_range(index - 1)
                            .map_or(BufferOffset::ZERO, |r| r.end)
                    };
                    let caret_in_block = caret_block_idx == Some(index)
                        || (shared_for_build.caret_buffer >= prev_buf_end
                            && shared_for_build.caret_buffer <= top_range.end);
                    let revealed_in_block = range_touches_reveal(&top_range, &cached.reveal);
                    let table_menu_in_block = wv
                        .window
                        .sub
                        .table_menu
                        .table_range
                        .as_ref()
                        .is_some_and(|r| r.start < top_range.end && r.end > top_range.start);
                    let may_have_media = shared_for_build.note_media_enabled
                        && crate::rich_islands::media::slice_may_contain_media(
                            doc.text(),
                            &top_range,
                        );

                    let build_row = || {
                        let block = {
                            let is_oversized =
                                top_range.end.get().saturating_sub(top_range.start.get())
                                    > crate::document::OVERSIZED_BLOCK_BYTES;
                            let cached_hit = if is_oversized && caret_in_block {
                                None
                            } else {
                                cached.block_cache.borrow().get(&index).cloned()
                            };
                            if let Some(hit) = cached_hit {
                                hit
                            } else {
                                let Some(projected) = block_snapshot_projected_for_caret(
                                    doc,
                                    &cached.viewport,
                                    index,
                                    caret_in_block.then_some(shared_for_build.caret_buffer),
                                ) else {
                                    return col().w_full();
                                };
                                let arc = std::sync::Arc::new(projected);
                                if !is_oversized {
                                    cached
                                        .block_cache
                                        .borrow_mut()
                                        .insert(index, std::sync::Arc::clone(&arc));
                                }
                                arc
                            }
                        };
                        let ctx = BlockRenderCtx::from_shared(
                            s,
                            &wv,
                            &wkey_build,
                            id,
                            doc,
                            pane,
                            is_focused_pane,
                            &pfx_build,
                            policy,
                            &cached.reveal,
                            theme,
                            scale,
                            &shared_for_build,
                        );
                        let mut dummy_caret = false;
                        // Keep a dedicated outer wrapper so `El::virtual_rows` stamps `vrow-*`
                        // onto the wrapper without overwriting the inner `block-*` element key
                        // when `mt == 0.0 && mb == 0.0` (e.g. Source mode or collapsed blanks).
                        col().w_full().child(render_semantic_block(
                            &ctx,
                            &block,
                            prev_buf_end,
                            &mut dummy_caret,
                            None,
                        ))
                    };

                    let is_glossary_block =
                        shared_for_build.glossary.glossary_block_at(index).is_some();
                    if caret_in_block
                        || revealed_in_block
                        || table_menu_in_block
                        || may_have_media
                        || is_glossary_block
                    {
                        return build_row();
                    }

                    let block_raw = doc.text().slice(top_range.clone());
                    let block_bytes = block_raw.as_bytes();
                    let block_hash = fast_hash_bytes(block_bytes);
                    let kind = doc.syntax().top_level_kind(index);
                    let has_math = shared_for_build.math_enabled
                        && (matches!(kind, Some(pica_markdown::SyntaxKind::MathBlock))
                            || block_bytes.contains(&b'$'));
                    let is_code_block = matches!(
                        kind,
                        Some(
                            pica_markdown::SyntaxKind::FencedCodeBlock
                                | pica_markdown::SyntaxKind::IndentedCodeBlock
                        )
                    );
                    let has_code = shared_for_build.highlight_enabled && is_code_block;
                    let is_table = matches!(kind, Some(pica_markdown::SyntaxKind::Table));
                    let diag_count = wv
                        .window
                        .sub
                        .problems
                        .active_rows()
                        .iter()
                        .filter(|r| {
                            r.diagnostic.span.start < top_range.end
                                && r.diagnostic.span.end > top_range.start
                        })
                        .count();
                    let has_find_overlap = shared_for_build
                        .find_matches
                        .iter()
                        .any(|(r, _)| r.start < top_range.end && r.end > top_range.start);
                    let has_agent_overlap = shared_for_build
                        .agent_ranges
                        .iter()
                        .any(|r| r.start < top_range.end && r.end > top_range.start)
                        || shared_for_build.inline_hunks.iter().any(|h| {
                            if h.range.is_empty() {
                                h.range.start >= top_range.start && h.range.start <= top_range.end
                            } else {
                                h.range.start < top_range.end && h.range.end > top_range.start
                            }
                        });
                    // Only blocks whose callbacks or overlays capture absolute buffer
                    // offsets depend on `top_range.start`; ordinary paragraphs, headings,
                    // inline/block math, quotes, callouts, lists, and code blocks remain
                    // 100% cache-hit across edits in earlier paragraphs!
                    let offset_dep = (is_table
                        || is_code_block
                        || diag_count > 0
                        || has_find_overlap
                        || has_agent_overlap)
                        .then_some(top_range.start.get());
                    let is_copied_code = is_code_block
                        && wv
                            .window
                            .copied_code_block
                            .is_some_and(|(doc_id, blk, _)| doc_id == id && blk == index);
                    let width_bucket = (shared_for_build.avail_width / 16.0).round() as i32;
                    let memo_id = format!("{pfx_build}mblk-{}-{index}", document_key(id));
                    let memo_ver = (
                        offset_dep,
                        block_hash,
                        doc.syntax().reference_epoch(),
                        (is_live, is_copied_code),
                        shared_for_build.theme_epoch,
                        has_math.then_some((
                            shared_for_build.math_epoch,
                            shared_for_build.math_num_sig,
                        )),
                        has_code.then_some(shared_for_build.highlight_epoch),
                        shared_for_build.glossary_sig,
                        diag_count,
                        has_find_overlap.then_some(shared_for_build.find_sig),
                        has_agent_overlap.then_some((
                            shared_for_build.agent_sig,
                            shared_for_build.inline_review_gen,
                        )),
                        (scale.to_bits(), width_bucket),
                    );
                    memo(&memo_id, memo_ver, build_row)
                },
            ),
    )
}

/// A transient visual leaf. Its text is immediately consumed by Rune's text
/// element; it is never stored as the editor's text truth.
struct LeafDisplay {
    text: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize, Option<Color>)>,
    caret_at: Option<usize>,
    highlights: Vec<(Range<usize>, Color)>,
    inline_widgets: Vec<(usize, f32, f32, f32, El)>,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn semantic_document(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    is_focused_pane: bool,
    key_prefix: &str,
    snapshot: &DocumentSnapshot,
    reveal: &[Range<BufferOffset>],
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let Some((document, pane, _)) = state.document_and_pane_in_slot(pane_slot, id) else {
        return text("Document unavailable").color(theme.error);
    };
    let shared = SharedDocMeta::build(
        host,
        state,
        id,
        pane_slot,
        document,
        pane,
        snapshot.policy,
        reveal,
    );
    let ctx = BlockRenderCtx::from_shared(
        host,
        state,
        window_key,
        id,
        document,
        pane,
        is_focused_pane,
        key_prefix,
        snapshot.policy,
        reveal,
        theme,
        scale,
        &shared,
    );

    let mut caret_rendered = false;
    let mut prev_buf_end = BufferOffset::ZERO;
    let mut blocks = col().w_full();

    if ctx.frontmatter_card_shown
        && let Some(card) = build_frontmatter_card(document, theme)
    {
        blocks = blocks.child(card);
    }

    let doc_end = document.text().end();
    let is_live = snapshot.policy.is_rendered();
    let doc_key_id = document_key(id);
    for block in &snapshot.blocks {
        let block_upper = block
            .leaves
            .last()
            .map_or(block.range.end, |l| l.range.end.max(block.range.end));
        let is_final_block = block_upper == doc_end;
        let caret_in_block = !caret_rendered
            && shared.caret_buffer >= prev_buf_end
            && (shared.caret_buffer < block_upper
                || (is_final_block && shared.caret_buffer == block_upper));
        let revealed_in_block = range_touches_reveal(&block.range, reveal);
        let table_menu_in_block = state
            .window
            .sub
            .table_menu
            .table_range
            .as_ref()
            .is_some_and(|r| r.start < block.range.end && r.end > block.range.start);
        let may_have_media = shared.note_media_enabled
            && crate::rich_islands::media::slice_may_contain_media(document.text(), &block.range);
        let is_glossary_block = shared.glossary.glossary_block_at(block.index).is_some();

        let block_el = if caret_in_block
            || revealed_in_block
            || table_menu_in_block
            || may_have_media
            || is_glossary_block
        {
            render_semantic_block(
                &ctx,
                block,
                prev_buf_end,
                &mut caret_rendered,
                if is_focused_pane {
                    Some(overlays)
                } else {
                    None
                },
            )
        } else {
            let block_raw = document.text().slice(block.range.clone());
            let block_bytes = block_raw.as_bytes();
            let block_hash = fast_hash_bytes(block_bytes);
            let kind = document.syntax().top_level_kind(block.index);
            let has_math = shared.math_enabled
                && (matches!(kind, Some(pica_markdown::SyntaxKind::MathBlock))
                    || block_bytes.contains(&b'$'));
            let is_code_block = matches!(
                kind,
                Some(
                    pica_markdown::SyntaxKind::FencedCodeBlock
                        | pica_markdown::SyntaxKind::IndentedCodeBlock
                )
            );
            let has_code = shared.highlight_enabled && is_code_block;
            let is_table = matches!(kind, Some(pica_markdown::SyntaxKind::Table));
            let diag_count = ctx
                .active_diags
                .iter()
                .filter(|r| {
                    r.diagnostic.span.start < block.range.end
                        && r.diagnostic.span.end > block.range.start
                })
                .count();
            let has_find_overlap = shared
                .find_matches
                .iter()
                .any(|(r, _)| r.start < block.range.end && r.end > block.range.start);
            let has_agent_overlap = shared
                .agent_ranges
                .iter()
                .any(|r| r.start < block.range.end && r.end > block.range.start)
                || shared.inline_hunks.iter().any(|h| {
                    if h.range.is_empty() {
                        h.range.start >= block.range.start && h.range.start <= block.range.end
                    } else {
                        h.range.start < block.range.end && h.range.end > block.range.start
                    }
                });
            let offset_dep = (is_table
                || is_code_block
                || diag_count > 0
                || has_find_overlap
                || has_agent_overlap)
                .then_some(block.range.start.get());
            let is_copied_code = is_code_block
                && state
                    .window
                    .copied_code_block
                    .is_some_and(|(doc_id, blk, _)| doc_id == id && blk == block.index);
            let width_bucket = (shared.avail_width / 16.0).round() as i32;
            let memo_id = format!("{key_prefix}smblk-{doc_key_id}-{}", block.index);
            let memo_ver = (
                offset_dep,
                block_hash,
                document.syntax().reference_epoch(),
                (is_live, is_copied_code),
                shared.theme_epoch,
                has_math.then_some((shared.math_epoch, shared.math_num_sig)),
                has_code.then_some(shared.highlight_epoch),
                shared.glossary_sig,
                diag_count,
                has_find_overlap.then_some(shared.find_sig),
                has_agent_overlap.then_some((shared.agent_sig, shared.inline_review_gen)),
                (scale.to_bits(), width_bucket),
            );
            let cur_prev = prev_buf_end;
            memo(&memo_id, memo_ver, || {
                let mut dummy_caret = false;
                render_semantic_block(&ctx, block, cur_prev, &mut dummy_caret, None)
            })
        };
        prev_buf_end = block_upper;
        blocks = blocks.child(block_el);
    }

    if !caret_rendered {
        blocks = blocks.child(trailing_caret_element(
            key_prefix,
            ctx.preedit,
            ctx.caret.clone(),
            theme,
        ));
    }
    blocks
}

#[allow(clippy::too_many_lines)]
fn render_semantic_block(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    initial_prev_buf_end: BufferOffset,
    caret_rendered: &mut bool,
    mut overlays: Option<&mut Vec<El>>,
) -> El {
    let theme = ctx.theme;
    let is_live = ctx.is_live;

    // Detect block-level Callout or Quote container so multi-leaf callouts and
    // blockquotes render as ONE cohesive card/rail rather than split per-leaf boxes.
    let block_callout: Option<(String, Range<BufferOffset>)> = if is_live
        && !block.leaves.is_empty()
    {
        let first = block.leaves[0].containers.iter().find_map(|c| match c {
            Container::Callout { kind, range } => Some((kind.clone(), range.clone())),
            _ => None,
        });
        first.filter(|(kind, range)| {
                block.leaves.iter().all(|l| {
                    l.containers.iter().any(|c| {
                        matches!(c, Container::Callout { kind: k, range: r } if k == kind && r == range)
                    })
                })
            })
    } else {
        None
    };
    let block_callout_kind = block_callout.as_ref().map(|(kind, _)| kind.clone());
    let block_is_quote = is_live
        && block_callout_kind.is_none()
        && !block.leaves.is_empty()
        && block
            .leaves
            .iter()
            .all(|l| l.containers.iter().any(|c| matches!(c, Container::Quote)));
    let skip_block_container = block_callout_kind.is_some() || block_is_quote;

    let mut block_element = col()
        .key(format!(
            "{}{}",
            ctx.key_prefix,
            block_key(ctx.id, block.index)
        ))
        .w_full()
        .gap(if is_live {
            ctx.typography.leaf_spacing.max(0.0)
        } else {
            0.0
        });
    let mut collapsed_blank_only = is_live && !block.leaves.is_empty();
    let all_blank_leaves = is_live
        && !block.leaves.is_empty()
        && block
            .leaves
            .iter()
            .all(|l| matches!(l.kind, LeafKind::Blank));
    if let Some(total_bytes) = block.oversized_bytes {
        let kb = total_bytes.div_ceil(1024);
        let notice = crate::i18n::text(
            "editor.oversized_block_notice",
            &[("kb".to_owned(), kb.to_string())],
            &format!("Fast raw mode for oversized single block ({kb} KiB) — lossless Rope intact"),
        );
        block_element = block_element.child(
            row()
                .key(format!(
                    "{}oversized-notice-{}",
                    ctx.key_prefix, block.index
                ))
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(5.0)
                .radius(6.0)
                .fill(theme.warning.alpha(if theme.dark { 0.12 } else { 0.09 }))
                .border(
                    1.0,
                    theme.warning.alpha(if theme.dark { 0.28 } else { 0.24 }),
                )
                .child(
                    text(notice)
                        .w_full()
                        .min_w(0.0)
                        .font(TextStyle::new(11.5, 500.0).lh(16.0))
                        .color(theme.warning)
                        .wrap_anywhere(),
                ),
        );
    }
    let mut prev_buf_end = initial_prev_buf_end;
    let leaf_count = block.leaves.len();

    // Partition inline Agent review hunks anchored to THIS block:
    // - Each hunk anchors to exactly ONE non-blank top-level block (eliminating
    //   duplicate cards across multi-block section edits & BlankLines!).
    // - Inside multi-leaf containers (e.g. a 7-item bullet list where only item #7
    //   changed), attach single-leaf hunks directly to that changed leaf so the
    //   diff comparison sits right next to the edited line instead of 6 items above.
    let active_hunk_id = ctx.host.app.inline_review.active_hunk_id();
    let inline_diff_mode = ctx.host.app.inline_review.view_mode();
    let mut leaf_hunks_map: Vec<Vec<&crate::agent_inline_review::InlineHunkSnapshot>> =
        vec![Vec::new(); leaf_count];
    let mut block_level_hunks: Vec<&crate::agent_inline_review::InlineHunkSnapshot> = Vec::new();
    if !ctx.inline_hunks.is_empty() {
        for h in ctx.inline_hunks {
            if hunk_anchor_block(ctx.document, h) != block.index {
                continue;
            }
            if leaf_count > 1
                && let Some(leaf_pos) = block.leaves.iter().position(|leaf| {
                    matches!(
                        leaf.kind,
                        LeafKind::Paragraph | LeafKind::Heading { .. } | LeafKind::HtmlBlock
                    ) && if h.range.is_empty() {
                        h.range.start >= leaf.range.start && h.range.start <= leaf.range.end
                    } else {
                        h.range.start >= leaf.range.start && h.range.end <= leaf.range.end
                    }
                })
            {
                leaf_hunks_map[leaf_pos].push(h);
                continue;
            }
            block_level_hunks.push(h);
        }
    }

    for (leaf_idx, leaf) in block.leaves.iter().enumerate() {
        let leaf_upper = if leaf_idx + 1 == leaf_count {
            leaf.range.end.max(block.range.end)
        } else {
            leaf.range.end
        };
        let is_final_leaf = leaf_upper == ctx.document.text().end();
        let caret_here = !*caret_rendered
            && ctx.caret_buffer >= prev_buf_end
            && (ctx.caret_buffer < leaf_upper || (is_final_leaf && ctx.caret_buffer == leaf_upper));
        let leaf_revealed = !ctx.policy.is_read_only()
            && (caret_here || range_touches_reveal(&leaf.range, ctx.reveal));

        // Collapsible document-bottom Glossary Card for pure `*[Term]: Definition` blocks.
        if is_live
            && !leaf_revealed
            && leaf_count == 1
            && let Some(gl_block) = ctx.glossary.glossary_block_at(block.index)
        {
            let doc_id = ctx.id;
            let wkey_tog = ctx.window_key.to_owned();
            let wkey_edit = ctx.window_key.to_owned();
            let expanded = ctx
                .state
                .window
                .sub
                .expanded_glossary_blocks
                .contains(&(doc_id, gl_block.block_index));
            let card = crate::definitions::glossary_block_card::<WorkbenchState>(
                gl_block,
                expanded,
                ctx.policy.is_read_only(),
                theme,
                move |s, blk_idx, _| {
                    if let Some(w) = s.windows.get_mut(&wkey_tog) {
                        let pair = (doc_id, blk_idx);
                        if !w.sub.expanded_glossary_blocks.remove(&pair) {
                            w.sub.expanded_glossary_blocks.insert(pair);
                        }
                    }
                },
                move |s, offset, tx| {
                    use crate::state::WindowHost as _;
                    let _ = s.route(&wkey_edit, |w| {
                        w.select_buffer_range(offset..offset, false);
                    });
                    tx.focus(EDITOR_KEY, false);
                },
            );
            block_element = block_element.child(card);
            prev_buf_end = leaf_upper;
            continue;
        }

        // Hide raw Frontmatter text when Live card is active and cursor is outside.
        if ctx.frontmatter_card_shown
            && matches!(leaf.kind, LeafKind::Frontmatter)
            && !leaf_revealed
        {
            prev_buf_end = leaf_upper;
            continue;
        }

        // Collapse unrevealed single BlankLines separators in Live/Reading mode so
        // `paragraph.margin_bottom` sets a crisp, book-like rhythm instead of adding
        // a 26px+ empty paragraph chasm between every pair of paragraphs.
        // Only reveal when the caret is genuinely inside the blank line (`caret_here`)
        // or a non-empty selection spans across it — never when the caret merely sits
        // at `leaf.range.end` (column 0 of the following paragraph!).
        let blank_revealed = !ctx.policy.is_read_only()
            && (caret_here
                || ctx.reveal.iter().any(|sel| {
                    !sel.is_empty() && sel.start < leaf.range.end && sel.end > leaf.range.start
                }));
        if is_live && !blank_revealed && matches!(leaf.kind, LeafKind::Blank) {
            let raw_blank = ctx.document.text().slice(leaf.range.clone());
            let newline_count = raw_blank.as_bytes().iter().filter(|&&b| b == b'\n').count();
            let extra_blank_lines = newline_count.saturating_sub(1);
            let spacer_h = (extra_blank_lines as f32) * 14.0;
            block_element = block_element.child(
                el().key(format!(
                    "{}blank-sep-b{}-{}",
                    ctx.key_prefix, block.index, leaf.index
                ))
                .w_full()
                .h(spacer_h),
            );
            prev_buf_end = leaf_upper;
            continue;
        }
        collapsed_blank_only = false;

        // Live Thematic Break hairline.
        if is_live && matches!(leaf.kind, LeafKind::ThematicBreak) && !leaf_revealed {
            let hr = ctx.sheet.thematic_break;
            block_element = block_element.child(
                el().key(format!(
                    "{}{}",
                    ctx.key_prefix,
                    crate::document::indexed_leaf_key(block.index, leaf.index)
                ))
                .w_full()
                .py(hr.padding_y.max(4.0))
                .child(
                    el().w_full()
                        .h(hr.border_bottom.max(1.0))
                        .fill(hr.accent_color),
                ),
            );
            prev_buf_end = leaf_upper;
            continue;
        }

        // Live Block Math (`$$ ... $$`) via RaTeX direct rasterizer + stylesheet box metrics.
        if ctx.math_enabled && matches!(leaf.kind, LeafKind::MathBlock) && !leaf_revealed {
            let raw = ctx
                .document
                .text()
                .slice(leaf.content_range.clone())
                .to_string();
            let body = raw
                .trim()
                .strip_prefix("$$")
                .and_then(|s| s.strip_suffix("$$"))
                .unwrap_or(raw.as_str())
                .trim();
            let blk_idx = block.index;
            let rel_off = leaf
                .content_range
                .start
                .get()
                .saturating_sub(block.range.start.get());
            let eq_label = ctx
                .math_block_numbers
                .get(&leaf.content_range.start.get())
                .or_else(|| ctx.math_block_numbers.get(&leaf.range.start.get()))
                .or_else(|| ctx.math_block_numbers.get(&block.range.start.get()))
                .map(String::as_str);
            let eq_key = eq_label.map(|_| {
                format!(
                    "{}math-eq-num-b{}-{}",
                    ctx.key_prefix, block.index, leaf.index
                )
            });
            let math_el = block_math_element_styled_numbered(
                &ctx.host.app.islands.math,
                body,
                theme,
                &ctx.sheet,
                ctx.scale,
                eq_label,
                eq_key,
            )
            .key(format!(
                "{}{}",
                ctx.key_prefix,
                crate::document::indexed_leaf_key(block.index, leaf.index)
            ))
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                let k = WorkbenchState::event_key(tx).to_owned();
                s.route(&k, |w| {
                    if let Some(at) = resolve_block_offset(w, blk_idx, rel_off) {
                        w.select_buffer_range(at..at, false);
                    }
                });
                tx.focus(EDITOR_KEY, false);
            });
            block_element = block_element.child(wrap_containers(
                block.index,
                block.range.start,
                leaf,
                math_el,
                theme,
                is_live,
                skip_block_container,
            ));
            prev_buf_end = leaf_upper;
            continue;
        }

        // Live Mermaid Diagram (`rune-mermaid` GPU vectors + ZoomPan + click-to-edit).
        if ctx.mermaid_enabled
            && !leaf_revealed
            && let LeafKind::CodeBlock {
                language: Some(lang),
            } = &leaf.kind
            && is_mermaid_language(lang)
        {
            let (code, _) =
                extract_fenced_code_body_with_start(ctx.document.text(), &leaf.content_range);
            let dkey = format!("mermaid-{:?}-{}", ctx.id, leaf.content_range.start.get());
            let zkey = dkey.clone();
            let wkey_z = ctx.window_key.to_owned();
            let current_zoom = ctx.state.window.sub.mermaid_zoom.get(&dkey);
            let click_at = leaf.content_range.start;
            let diagram = ctx
                .host
                .app
                .islands
                .mermaid
                .render_zoomable_card_editable::<WorkbenchState>(
                    &dkey,
                    &code,
                    theme,
                    ctx.avail_width,
                    current_zoom,
                    move |s| {
                        s.windows
                            .get_mut(&wkey_z)
                            .unwrap_or_else(|| unreachable!("window exists"))
                            .sub
                            .mermaid_zoom
                            .get_mut(&zkey)
                    },
                    move |s, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| w.select_buffer_range(click_at..click_at, false));
                        tx.focus(EDITOR_KEY, false);
                    },
                );
            block_element = block_element.child(wrap_containers(
                block.index,
                block.range.start,
                leaf,
                diagram,
                theme,
                is_live,
                skip_block_container,
            ));
            prev_buf_end = leaf_upper;
            continue;
        }

        // Live Interactive 2D GFM Table (`TableModel` + anchored `TableMenuState`).
        // Stays a crisp 2D grid even while actively editing inside a single cell!
        if is_live
            && matches!(leaf.kind, LeafKind::Table)
            && let Some(table_view) = TableView::at(ctx.document.syntax(), leaf.content_range.start)
        {
            let active_cell_edit = if leaf_revealed {
                build_active_table_cell(ctx, leaf, &table_view)
            } else {
                None
            };
            if !leaf_revealed || active_cell_edit.is_some() {
                if active_cell_edit.is_some() {
                    *caret_rendered = true;
                }
                let proj_runs: Vec<pica_editor::Run> = leaf
                    .runs
                    .iter()
                    .map(|r| pica_editor::Run {
                        range: r.range.clone(),
                        style: r.style,
                        class: r.class,
                        link: r.link.clone(),
                    })
                    .collect();
                let model = TableModel::from_table(
                    ctx.document.text(),
                    &table_view,
                    &proj_runs,
                    ctx.document.revision(),
                );
                let callbacks = make_table_callbacks(ctx.window_key);
                let table_math =
                    ctx.math_enabled
                        .then_some(crate::rich_islands::TableMathContext {
                            store: &ctx.host.app.islands.math,
                            scale: ctx.scale,
                        });
                let table_el = table_island_view_with_edit(
                    &model,
                    &ctx.state.window.sub.table_menu,
                    theme,
                    callbacks,
                    overlays.as_deref_mut(),
                    ctx.table_ops_enabled,
                    active_cell_edit.as_ref(),
                    table_math,
                    Some(ctx.glossary),
                    Some(&ctx.sheet),
                );
                block_element = block_element.child(wrap_containers(
                    block.index,
                    block.range.start,
                    leaf,
                    table_el,
                    theme,
                    is_live,
                    skip_block_container,
                ));
                prev_buf_end = leaf_upper;
                continue;
            }
        }

        // Tree-sitter fenced-code highlight spans (when enabled & ready), anchored at
        // the exact buffer offset right after the opening fence line.
        let code_highlights: Option<Vec<(Range<BufferOffset>, Color)>> = if ctx.highlight_enabled
            && let LeafKind::CodeBlock {
                language: Some(lang),
            } = &leaf.kind
        {
            let (code, body_start) =
                extract_fenced_code_body_with_start(ctx.document.text(), &leaf.content_range);
            CodeSource::from_plain(&code, body_start).and_then(|src| {
                let (_, slot) =
                    ctx.host
                        .app
                        .islands
                        .highlight
                        .lookup(&src, lang, ctx.document.revision())?;
                match slot {
                    HighlightSlot::Ready(scopes) => Some(
                        scopes
                            .iter()
                            .flat_map(|sp| src.map_scope(&sp.range, sp.scope))
                            .map(|b| (b.range, theme.syntax.code_scope_color(b.scope, theme.ink)))
                            .collect(),
                    ),
                    _ => None,
                }
            })
        } else {
            None
        };

        // Native inline math widgets (`$...$`) + interactive footnote chips (`[^id]`)
        // replacing their source spans via `InlineBox` on a per-span basis (matching
        // inline bold/code so editing a neighboring word never collapses formulas!).
        let mut inline_replacements: Vec<(Range<BufferOffset>, f32, f32, f32, El)> =
            if ctx.math_enabled && is_live {
                let raw_runs: Vec<pica_editor::Run> = leaf
                    .runs
                    .iter()
                    .map(|r| pica_editor::Run {
                        range: r.range.clone(),
                        style: r.style,
                        class: r.class,
                        link: r.link.clone(),
                    })
                    .collect();
                let leaf_math_size = ctx.sheet.inline_math_size(&leaf.kind);
                let leaf_math_color = ctx.sheet.block_for_leaf(&leaf.kind).color;
                inline_math_spans(ctx.document.text(), &raw_runs)
                    .into_iter()
                    .filter_map(|sp| {
                        if !ctx.policy.is_read_only() && range_touches_reveal(&sp.range, ctx.reveal)
                        {
                            return None;
                        }
                        let body_src = ctx.document.text().slice(sp.body.clone()).to_string();
                        let (w, h, baseline, el) = inline_math_box_sized(
                            &ctx.host.app.islands.math,
                            &body_src,
                            leaf_math_size,
                            leaf_math_color,
                            ctx.scale,
                        )?;
                        let blk_idx = block.index;
                        let rel_off = sp.body.start.get().saturating_sub(block.range.start.get());
                        let clickable = el.cursor(Cursor::Pointer).on_press_tx(
                            move |s: &mut WorkbenchState, tx| {
                                let k = WorkbenchState::event_key(tx).to_owned();
                                s.route(&k, |w| {
                                    if let Some(at) = resolve_block_offset(w, blk_idx, rel_off) {
                                        w.select_buffer_range(at..at, false);
                                    }
                                });
                                tx.focus(EDITOR_KEY, false);
                            },
                        );
                        let math_key = format!(
                            "inline-math-{}-{}",
                            sp.range.start.get(),
                            sp.range.end.get()
                        );
                        Some((
                            sp.range,
                            w + 4.0,
                            h,
                            baseline,
                            row().key(math_key).px(2.0).items_center().child(clickable),
                        ))
                    })
                    .collect()
            } else {
                Vec::new()
            };
        if is_live {
            let mut fn_groups: Vec<(Range<BufferOffset>, String)> = Vec::new();
            for r in &leaf.runs {
                if r.style.contains(RunStyle::FOOTNOTE_REF) {
                    if let Some((last_r, last_txt)) = fn_groups.last_mut()
                        && last_r.end == r.range.start
                    {
                        last_r.end = r.range.end;
                        last_txt.push_str(&r.text);
                    } else {
                        fn_groups.push((r.range.clone(), r.text.clone()));
                    }
                }
            }
            let host_font_sz = leaf_font(leaf, is_live, block_is_quote, theme, &ctx.sheet).size;
            for (fn_idx, (fn_range, fn_raw)) in fn_groups.into_iter().enumerate() {
                if !ctx.policy.is_read_only() && range_touches_reveal(&fn_range, ctx.reveal) {
                    continue;
                }
                let id = fn_raw
                    .trim()
                    .strip_prefix("[^")
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(fn_raw.trim())
                    .to_owned();
                if id.is_empty() {
                    continue;
                }
                let def = ctx.glossary.footnote(&id);
                let number = def.and_then(|d| d.number);
                let body = def.map(|d| d.body_markdown.clone()).unwrap_or_default();
                let def_offset = def.map(|d| d.range.start);
                let anchor_key = format!(
                    "{}footnote-ref-b{}-l{}-{fn_idx}",
                    ctx.key_prefix, block.index, leaf.index
                );
                let wkey_fn = ctx.window_key.to_owned();
                let (w, h, baseline, pill) =
                    crate::definitions::footnote_chip_widget::<WorkbenchState>(
                        anchor_key,
                        id,
                        number,
                        body,
                        def_offset,
                        host_font_sz,
                        theme,
                        move |s, pop, _| {
                            if let Some(w) = s.windows.get_mut(&wkey_fn) {
                                toggle_definition_popover(&mut w.sub.definition_popover, pop);
                            }
                        },
                    );
                inline_replacements.push((fn_range, w, h, baseline, pill));
            }
        }

        // Collect ALL overlapping diagnostics on this leaf (exact buffer spans + localized summary).
        let leaf_diags: Vec<(
            usize,
            Range<BufferOffset>,
            pica_markdown::DiagnosticSeverity,
            &'static str,
            String,
        )> = ctx
            .active_diags
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                r.diagnostic.span.start < leaf.range.end && r.diagnostic.span.end > leaf.range.start
            })
            .map(|(idx, r)| {
                (
                    idx,
                    r.diagnostic.span.clone(),
                    r.diagnostic.severity,
                    r.diagnostic.code.as_str(),
                    crate::i18n::diagnostic_message(&r.diagnostic),
                )
            })
            .collect();

        let glossary_for_leaf = (is_live
            && !leaf_revealed
            && matches!(leaf.kind, LeafKind::Paragraph)
            && !ctx.glossary.entries.is_empty())
        .then_some((ctx.glossary, block.index, ctx.key_prefix, ctx.window_key));

        let display = leaf_display(
            leaf,
            caret_here.then_some(ctx.caret_buffer),
            ctx.policy,
            &ctx.selection_buffer,
            ctx.find_matches,
            ctx.agent_ranges,
            &leaf_diags,
            code_highlights.as_deref(),
            inline_replacements,
            glossary_for_leaf,
            ctx.preedit,
            theme,
            &ctx.sheet,
        );
        *caret_rendered |= display.caret_at.is_some();

        let empty_callout_title = leaf_idx == 0
            && block_callout_kind.is_some()
            && !leaf_revealed
            && display.text.trim().is_empty();

        // Check local media embeds on this single leaf via CST (supports standalone
        // `![](img.png)` empty alt, `![alt](img.png)`, reference images, `<img src="...">`,
        // AND prose paragraphs with inline images like `如下所示：\n![](img.png)`).
        let (leaf_embeds, is_standalone_media) = if ctx.note_media_enabled {
            leaf_media_embeds(ctx.document, leaf)
        } else {
            (Vec::new(), false)
        };

        let mut rendered_leaf = if !leaf_revealed
            && is_standalone_media
            && let Some(embed) = leaf_embeds.first()
        {
            // Standalone media embed: render the crisp media card directly without
            // duplicating alt text above it; clicking non-interactive area reveals source.
            let slot = ctx
                .host
                .app
                .islands
                .media
                .snapshot(ctx.doc_rel, &embed.destination);
            let media_cbs = make_media_callbacks(ctx);
            let card = media_island_view(
                ctx.doc_rel,
                embed,
                slot.as_ref(),
                theme,
                ctx.avail_width,
                &media_cbs,
            );
            let click_at = leaf.range.start;
            let is_player = matches!(
                slot,
                Some(crate::rich_islands::MediaSlot::PlayerReady { .. })
            );
            if is_player {
                card
            } else {
                col()
                    .key(format!(
                        "{}{}",
                        ctx.key_prefix,
                        crate::document::indexed_leaf_key(block.index, leaf.index)
                    ))
                    .w_full()
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| w.select_buffer_range(click_at..click_at, false));
                        tx.focus(EDITOR_KEY, false);
                    })
                    .child(card)
            }
        } else {
            let code_copy_info = if is_live && matches!(leaf.kind, LeafKind::CodeBlock { .. }) {
                let (code_body, _) =
                    extract_fenced_code_body_with_start(ctx.document.text(), &leaf.content_range);
                let copied = ctx
                    .state
                    .window
                    .copied_code_block
                    .is_some_and(|(doc_id, blk, _)| doc_id == ctx.id && blk == block.index);
                Some((ctx.id, code_body, copied))
            } else {
                None
            };
            let source_start_line = (!is_live)
                .then(|| ctx.document.text().offset_to_point(leaf.range.start).row as usize + 1);
            let mut base = leaf_element(
                ctx.key_prefix,
                block.index,
                leaf,
                display,
                theme,
                &ctx.sheet,
                is_live,
                leaf_revealed,
                block_is_quote,
                ctx.caret.clone(),
                &leaf_diags,
                Some(ctx.window_key),
                code_copy_info,
                source_start_line,
            );
            // Floating anchored formula preview card beneath a revealed math block or
            // math-bearing leaf so users see real-time RaTeX rendering with ZERO vertical jump!
            if ctx.math_enabled
                && is_live
                && leaf_revealed
                && let Some(ref mut ov) = overlays
                && let Some(preview) = build_live_math_edit_preview(ctx, block.index, leaf)
            {
                let anchor_k = format!(
                    "{}{}",
                    ctx.key_prefix,
                    crate::document::indexed_leaf_key(block.index, leaf.index)
                );
                ov.push(
                    crate::theme::frosted_surface(preview, theme, 8.0)
                        .anchored_fit(anchor_k, rune::Side::Bottom, rune::Align::Start, 6.0)
                        .anchored_margin(8.0),
                );
            }
            if !leaf_embeds.is_empty() {
                let media_cbs = make_media_callbacks(ctx);
                let mut stack = col().w_full().gap(8.0).child(base);
                for embed in &leaf_embeds {
                    let slot = ctx
                        .host
                        .app
                        .islands
                        .media
                        .snapshot(ctx.doc_rel, &embed.destination);
                    stack = stack.child(media_island_view(
                        ctx.doc_rel,
                        embed,
                        slot.as_ref(),
                        theme,
                        ctx.avail_width,
                        &media_cbs,
                    ));
                }
                base = stack;
            }
            base
        };

        // Style the first leaf of a Live callout block as a crisp bold accent title,
        // synthesizing a default title ("Note", "Tip", "Warning", ...) when none was written.
        if leaf_idx == 0
            && let Some(kind) = &block_callout_kind
        {
            let family = CalloutFamily::from_kind(kind);
            let (accent, _) = theme.callout_colors(family);
            let badge = match family {
                CalloutFamily::Info => "ⓘ",
                CalloutFamily::Success => "✦",
                CalloutFamily::Warning => "⚠",
                CalloutFamily::Danger => "×",
            };
            let title_content = if empty_callout_title {
                let blk_idx = block.index;
                let rel_off = leaf
                    .content_range
                    .start
                    .get()
                    .saturating_sub(block.range.start.get());
                text(callout_default_title(kind))
                    .key(format!(
                        "{}{}",
                        ctx.key_prefix,
                        crate::document::indexed_leaf_key(block.index, leaf.index)
                    ))
                    .font(TextStyle::new(theme.body.size, 650.0).lh(theme.body.line_height))
                    .color(accent)
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(at) = resolve_block_offset(w, blk_idx, rel_off) {
                                w.select_buffer_range(at..at, false);
                            }
                        });
                        tx.focus(EDITOR_KEY, false);
                    })
            } else {
                rendered_leaf
            };
            rendered_leaf = row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(badge)
                        .font(TextStyle::new(14.0, 650.0).lh(20.0))
                        .color(accent),
                )
                .child(el().grow(1.0).min_w(0.0).child(title_content));
        }

        let mut leaf_node = wrap_containers(
            block.index,
            block.range.start,
            leaf,
            rendered_leaf,
            theme,
            is_live,
            skip_block_container,
        );
        if !leaf_hunks_map[leaf_idx].is_empty() {
            let lh = &leaf_hunks_map[leaf_idx];
            let is_active = active_hunk_id.is_some_and(|aid| lh.iter().any(|h| h.id == aid));
            leaf_node =
                wrap_block_with_inline_review(leaf_node, lh, is_active, inline_diff_mode, theme);
        }
        block_element = block_element.child(leaf_node);
        prev_buf_end = leaf_upper;
    }

    let mut outer_box = block
        .leaves
        .first()
        .map_or(ctx.sheet.paragraph, |l| ctx.sheet.block_for_leaf(&l.kind));
    if let Some(kind) = block_callout_kind {
        let family = CalloutFamily::from_kind(&kind);
        let (accent, default_fill) = theme.callout_colors(family);
        let cb = ctx.sheet.callout;
        outer_box = cb;
        let fill = cb.background.unwrap_or(default_fill);
        block_element = col()
            .w_full()
            .min_w(0.0)
            .px(cb.padding_x)
            .py(cb.padding_y)
            .radius(cb.radius)
            .fill(fill)
            .border_sides([0.0, 0.0, 0.0, cb.border_left.max(3.0)], accent.alpha(0.82))
            .child(block_element);
    } else if block_is_quote {
        let qb = ctx.sheet.quote;
        outer_box = qb;
        let mut q = col()
            .w_full()
            .min_w(0.0)
            .pl(qb.padding_x)
            .pr(qb.padding_x.min(16.0))
            .py(qb.padding_y)
            .radius(qb.radius);
        if let Some(bg) = qb.background {
            q = q.fill(bg);
        } else {
            q = q.fill(theme.sunken.alpha(if theme.dark { 0.30 } else { 0.38 }));
        }
        if qb.border_left > 0.0 {
            q = q.border_sides([0.0, 0.0, 0.0, qb.border_left], qb.accent_color);
        }
        block_element = q.child(block_element);
    }
    if !block_level_hunks.is_empty() {
        let is_active =
            active_hunk_id.is_some_and(|aid| block_level_hunks.iter().any(|h| h.id == aid));
        block_element = wrap_block_with_inline_review(
            block_element,
            &block_level_hunks,
            is_active,
            inline_diff_mode,
            theme,
        );
    }
    let mt = if is_live && !collapsed_blank_only && !all_blank_leaves {
        outer_box.effective_margin_top(block.index == 0)
    } else {
        0.0
    };
    let mb = if is_live && !collapsed_blank_only && !all_blank_leaves {
        outer_box.margin_bottom
    } else {
        0.0
    };
    if mt > 0.0 || mb > 0.0 {
        block_element = col().w_full().pt(mt).pb(mb).child(block_element);
    }
    block_element
}

/// Resolves the single canonical top-level block index that owns an inline
/// Agent review card, skipping leading `BlankLines` so multi-block edits never
/// duplicate cards across headings, blank separators, and following paragraphs.
fn hunk_anchor_block(
    doc: &pica_editor::DocumentSession,
    hunk: &crate::agent_inline_review::InlineHunkSnapshot,
) -> usize {
    let syntax = doc.syntax();
    let count = syntax.top_level_count();
    if count == 0 {
        return 0;
    }
    let mut idx = syntax
        .top_level_index_at(hunk.range.start)
        .unwrap_or_else(|| count.saturating_sub(1));
    while idx + 1 < count
        && syntax.top_level_kind(idx) == Some(pica_markdown::SyntaxKind::BlankLines)
        && syntax
            .top_level_range(idx)
            .is_some_and(|r| r.end < hunk.range.end)
    {
        idx += 1;
    }
    idx
}

fn clamp_diff_preview(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (line_idx, line) in raw.trim().lines().enumerate() {
        if line_idx >= 4 || out.chars().count() >= max_chars {
            truncated = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        for ch in line.chars() {
            if out.chars().count() >= max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
        }
    }
    if truncated {
        out.push('…');
    }
    out
}

fn build_editorial_unified_diff(
    first_id: u64,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    theme: WorkbenchTheme,
) -> Option<El> {
    use crate::agent_inline_review::{DiffOp, diff_editorial_tokens};

    let mut before_all = String::new();
    let mut after_all = String::new();
    for h in hunks {
        if !before_all.is_empty() && !h.before_text.is_empty() {
            before_all.push(' ');
        }
        before_all.push_str(h.before_text.trim());
        if !after_all.is_empty() && !h.after_text.is_empty() {
            after_all.push(' ');
        }
        after_all.push_str(h.after_text.trim());
    }
    let before_clamped = clamp_diff_preview(&before_all, 260);
    let after_clamped = clamp_diff_preview(&after_all, 260);
    let ops = diff_editorial_tokens(&before_clamped, &after_clamped);
    if ops.is_empty() {
        return None;
    }

    let mut text_buf = String::new();
    let mut spans = Vec::new();
    let mut strikes = Vec::new();
    let del_bg = theme.error.alpha(if theme.dark { 0.14 } else { 0.10 });
    let ins_bg = theme.saved.alpha(if theme.dark { 0.16 } else { 0.12 });
    for op in ops {
        match op {
            DiffOp::Equal(s) => {
                let start = text_buf.len();
                text_buf.push_str(&s);
                let end = text_buf.len();
                spans.push(Span::new(start, end).color(theme.muted));
            }
            DiffOp::Delete(s) => {
                let start = text_buf.len();
                text_buf.push_str(&s);
                let end = text_buf.len();
                spans.push(
                    Span::new(start, end)
                        .color(theme.error.alpha(0.88))
                        .bg(del_bg, 3.0),
                );
                strikes.push((start, end, Some(theme.error.alpha(0.65))));
            }
            DiffOp::Insert(s) => {
                let start = text_buf.len();
                text_buf.push_str(&s);
                let end = text_buf.len();
                spans.push(
                    Span::new(start, end)
                        .color(theme.ink)
                        .weight(520.0)
                        .bg(ins_bg, 3.0),
                );
            }
        }
    }

    Some(
        col()
            .key(format!("agent-hunk-diff-{first_id}"))
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(theme.canvas.alpha(if theme.dark { 0.72 } else { 0.88 }))
            .border(1.0, theme.rule.alpha(0.45))
            .clip_rounded(6.0)
            .child(
                text(text_buf)
                    .font(TextStyle::new(13.0, 420.0).lh(22.0))
                    .color(theme.muted)
                    .spans(spans)
                    .strikes(strikes)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            ),
    )
}

fn build_editorial_split_diff(
    first_id: u64,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    theme: WorkbenchTheme,
) -> Option<El> {
    use crate::agent_inline_review::{DiffOp, diff_editorial_tokens};

    let mut before_all = String::new();
    let mut after_all = String::new();
    for h in hunks {
        if !before_all.is_empty() && !h.before_text.is_empty() {
            before_all.push(' ');
        }
        before_all.push_str(h.before_text.trim());
        if !after_all.is_empty() && !h.after_text.is_empty() {
            after_all.push(' ');
        }
        after_all.push_str(h.after_text.trim());
    }
    let before_clamped = clamp_diff_preview(&before_all, 240);
    let after_clamped = clamp_diff_preview(&after_all, 240);
    let ops = diff_editorial_tokens(&before_clamped, &after_clamped);
    if ops.is_empty() {
        return None;
    }

    let mut left_text = String::new();
    let mut left_spans = Vec::new();
    let mut left_strikes = Vec::new();
    let mut right_text = String::new();
    let mut right_spans = Vec::new();
    let del_bg = theme.error.alpha(if theme.dark { 0.14 } else { 0.10 });
    let ins_bg = theme.saved.alpha(if theme.dark { 0.16 } else { 0.12 });

    for op in ops {
        match op {
            DiffOp::Equal(s) => {
                let ls = left_text.len();
                left_text.push_str(&s);
                left_spans.push(Span::new(ls, left_text.len()).color(theme.muted));

                let rs = right_text.len();
                right_text.push_str(&s);
                right_spans.push(Span::new(rs, right_text.len()).color(theme.muted));
            }
            DiffOp::Delete(s) => {
                let ls = left_text.len();
                left_text.push_str(&s);
                let le = left_text.len();
                left_spans.push(
                    Span::new(ls, le)
                        .color(theme.error.alpha(0.90))
                        .bg(del_bg, 3.0),
                );
                left_strikes.push((ls, le, Some(theme.error.alpha(0.65))));
            }
            DiffOp::Insert(s) => {
                let rs = right_text.len();
                right_text.push_str(&s);
                let re = right_text.len();
                right_spans.push(
                    Span::new(rs, re)
                        .color(theme.ink)
                        .weight(520.0)
                        .bg(ins_bg, 3.0),
                );
            }
        }
    }
    if left_text.is_empty() {
        left_text.push('—');
    }
    if right_text.is_empty() {
        right_text.push('—');
    }

    let before_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .px(10.0)
        .py(8.0)
        .child(
            text(crate::i18n::tr("review.inline_before_label"))
                .font(TextStyle::new(10.5, 520.0).lh(14.0))
                .color(theme.muted.alpha(0.75))
                .truncate()
                .min_w(0.0),
        )
        .child(
            text(left_text)
                .font(TextStyle::new(12.5, 420.0).lh(21.0))
                .color(theme.muted)
                .spans(left_spans)
                .strikes(left_strikes)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    let after_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .px(10.0)
        .py(8.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.45))
        .child(
            text(crate::i18n::tr("review.inline_after_label"))
                .font(TextStyle::new(10.5, 520.0).lh(14.0))
                .color(theme.muted.alpha(0.75))
                .truncate()
                .min_w(0.0),
        )
        .child(
            text(right_text)
                .font(TextStyle::new(12.5, 420.0).lh(21.0))
                .color(theme.ink)
                .spans(right_spans)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    Some(
        row()
            .key(format!("agent-hunk-split-{first_id}"))
            .w_full()
            .min_w(0.0)
            .radius(6.0)
            .fill(theme.canvas.alpha(if theme.dark { 0.78 } else { 0.92 }))
            .border(1.0, theme.rule.alpha(0.48))
            .clip_rounded(6.0)
            .items_start()
            .child(before_col)
            .child(after_col),
    )
}

fn wrap_block_with_inline_review(
    block_el: El,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    is_active: bool,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    theme: WorkbenchTheme,
) -> El {
    let first_id = hunks[0].id;
    let ids_keep: Vec<u64> = hunks.iter().map(|h| h.id).collect();
    let ids_revert = ids_keep.clone();
    let badge_text = if hunks.len() == 1 {
        hunks[0].client.clone()
    } else {
        crate::i18n::text(
            "review.inline_edits_badge",
            &[
                ("client".to_owned(), hunks[0].client.clone()),
                ("count".to_owned(), hunks.len().to_string()),
            ],
            &format!("{} · {} edits", hunks[0].client, hunks.len()),
        )
    };
    let undo_label = crate::i18n::tr("review.inline_undo");
    let keep_label = crate::i18n::tr("review.inline_keep");

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(el().size(5.0, 5.0).radius(2.5).fill(if is_active {
                    theme.accent
                } else {
                    theme.muted.alpha(0.45)
                }))
                .child(
                    text(badge_text)
                        .font(TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(theme.muted),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    row()
                        .key(format!("agent-hunk-revert-{first_id}"))
                        .role("button")
                        .label(undo_label.clone())
                        .focusable(true)
                        .h(20.0)
                        .px(8.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .fill(Color::TRANSPARENT)
                        .hover(theme.error.alpha(if theme.dark { 0.16 } else { 0.10 }))
                        .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                            let _ =
                                crate::workbench_host::inline_review_revert_hunks(s, &ids_revert);
                        })
                        .child(
                            text(undo_label)
                                .font(TextStyle::new(11.0, 500.0).lh(14.0))
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    row()
                        .key(format!("agent-hunk-keep-{first_id}"))
                        .role("button")
                        .label(keep_label.clone())
                        .focusable(true)
                        .h(20.0)
                        .px(8.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .fill(theme.hover)
                        .hover(theme.active_tab)
                        .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                            crate::workbench_host::inline_review_keep_hunks(s, &ids_keep);
                        })
                        .child(
                            text(keep_label)
                                .font(TextStyle::new(11.0, 520.0).lh(14.0))
                                .color(theme.ink)
                                .a11y_hidden(),
                        ),
                ),
        );

    if matches!(mode, crate::agent_inline_review::InlineDiffViewMode::Clean) {
        return col()
            .key(format!("agent-hunk-card-{first_id}"))
            .w_full()
            .gap(6.0)
            .py(4.0)
            .child(
                row()
                    .w_full()
                    .pb(4.0)
                    .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.35))
                    .child(header),
            )
            .child(block_el);
    }

    let mut card = col()
        .key(format!("agent-hunk-card-{first_id}"))
        .w_full()
        .gap(8.0)
        .px(12.0)
        .py(9.0)
        .radius(8.0)
        .fill(theme.sunken.alpha(if theme.dark { 0.58 } else { 0.65 }))
        .border(
            1.0,
            if is_active {
                theme.ink.alpha(if theme.dark { 0.22 } else { 0.16 })
            } else {
                theme.rule.alpha(0.55)
            },
        )
        .child(header);

    match mode {
        crate::agent_inline_review::InlineDiffViewMode::Inline => {
            if let Some(diff_el) = build_editorial_unified_diff(first_id, hunks, theme) {
                card = card.child(diff_el);
            }
        }
        crate::agent_inline_review::InlineDiffViewMode::Split => {
            if let Some(split_el) = build_editorial_split_diff(first_id, hunks, theme) {
                card = card.child(split_el);
            }
        }
        crate::agent_inline_review::InlineDiffViewMode::Clean => {}
    }

    card.child(block_el)
}

fn make_media_callbacks(ctx: &BlockRenderCtx<'_>) -> MediaCallbacks<WorkbenchState> {
    let doc_rev = ctx.document.revision();
    let retry_path = ctx.doc_path.cloned();
    MediaCallbacks::<WorkbenchState> {
        on_toggle_play: Rc::new(|s, doc, dest, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.toggle_play();
            }
        }),
        on_seek: Rc::new(|s, doc, dest, frac, done, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.seek_fraction(frac, !done);
            }
        }),
        on_toggle_mute: Rc::new(|s, doc, dest, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.toggle_mute();
            }
        }),
        on_volume: Rc::new(|s, doc, dest, vol, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.set_volume(vol);
            }
        }),
        on_retry: Rc::new(move |s, doc, dest, _| {
            if let Some(path) = &retry_path {
                s.app.islands.media.retry(
                    &doc,
                    &dest,
                    doc_rev,
                    &s.workspace.media_files(path),
                    IMAGE_BOX_POINTS,
                );
            }
        }),
        on_key: Rc::new(|s, doc, dest, ev, tx| {
            let Some(player) = s.app.islands.media.player(&doc, &dest) else {
                return false;
            };
            match handle_media_key(&player, ev) {
                crate::rich_islands::media::MediaKeyOutcome::Handled => true,
                crate::rich_islands::media::MediaKeyOutcome::Dismissed => {
                    let k = WorkbenchState::event_key(tx).to_owned();
                    if let Some(w) = s.windows.get_mut(&k) {
                        w.media_player_focus_index = None;
                    }
                    tx.focus(EDITOR_KEY, false);
                    true
                }
                crate::rich_islands::media::MediaKeyOutcome::Ignored => false,
            }
        }),
    }
}

/// Builds an [`ActiveCellDisplay`] when the pane's sole selection/caret resides
/// inside one cell of `table_view`, letting the 2D table stay rendered in-place
/// while editing text directly inside `DocumentSession`.
fn build_active_table_cell(
    ctx: &BlockRenderCtx<'_>,
    leaf: &LeafSnapshot,
    table_view: &TableView,
) -> Option<ActiveCellDisplay> {
    if ctx.pane.selections().selections().len() != 1 {
        return None;
    }
    let primary = ctx.pane.selections().primary();
    let sel_start = primary.start();
    let sel_end = primary.end();
    let cell = table_view.cell_at(sel_start)?;
    if table_view.cell_at(sel_end) != Some(cell) {
        return None;
    }
    let cell_range = table_view.cell_range(cell.0, cell.1)?;

    let mut content = String::new();
    let mut spans = Vec::new();
    let mut strikes = Vec::new();
    let mut highlights = Vec::new();
    let mut caret_at = None;
    let mut fallback_after: Option<usize> = None;
    let mut fallback_before: Option<usize> = None;

    for run in &leaf.runs {
        let ov_start = run.range.start.max(cell_range.start);
        let ov_end = run.range.end.min(cell_range.end);
        if ov_start >= ov_end {
            continue;
        }
        let local_off_start = ov_start.get().saturating_sub(run.range.start.get());
        let local_off_end = ov_end.get().saturating_sub(run.range.start.get());
        let slice = run.text.get(local_off_start..local_off_end)?;
        let start = content.len();
        content.push_str(slice);
        let end = content.len();
        if end > start {
            spans.push(run_span(
                run,
                start..end,
                &leaf.kind,
                ctx.theme,
                &ctx.sheet,
                ctx.is_live,
            ));
            if run.style.contains(RunStyle::STRIKETHROUGH) && !run.style.contains(RunStyle::SYNTAX)
            {
                strikes.push((start, end, Some(ctx.theme.muted)));
            }
        }
        if caret_at.is_none() {
            if ctx.caret_buffer >= ov_start && ctx.caret_buffer <= ov_end {
                let delta = (ctx.caret_buffer.get() - ov_start.get()).min(end - start);
                let mut at = start + delta;
                while at > start && !content.is_char_boundary(at) {
                    at -= 1;
                }
                caret_at = Some(at);
            } else if ctx.caret_buffer > ov_end {
                fallback_after = Some(end);
            } else if fallback_before.is_none() {
                fallback_before = Some(start);
            }
        }
        let map_buf_range = |range: &Range<BufferOffset>| -> Option<Range<usize>> {
            if range.start >= range.end {
                return None;
            }
            let s_buf = range.start.max(ov_start);
            let e_buf = range.end.min(ov_end);
            if s_buf < e_buf {
                let s = start + (s_buf.get() - ov_start.get());
                let e = start + (e_buf.get() - ov_start.get());
                if e <= end { Some(s..e) } else { None }
            } else {
                None
            }
        };
        if ctx.preedit.is_none()
            && let Some(sel) = map_buf_range(&ctx.selection_buffer)
        {
            highlights.push((sel, ctx.theme.selection));
        }
        for (match_range, is_active) in ctx.find_matches {
            if let Some(m) = map_buf_range(match_range) {
                highlights.push((
                    m,
                    if *is_active {
                        ctx.theme.find_active
                    } else {
                        ctx.theme.find_match
                    },
                ));
            }
        }
    }

    if caret_at.is_none()
        && ctx.caret_buffer >= cell_range.start
        && ctx.caret_buffer <= cell_range.end
    {
        caret_at = fallback_after.or(fallback_before).or(Some(content.len()));
    }
    if let Some(at) = caret_at
        && let Some(text_pre) = ctx.preedit
        && !text_pre.is_empty()
    {
        content.insert_str(at, text_pre);
        shift_spans_and_strikes(&mut spans, &mut strikes, at, text_pre.len());
        spans.push(
            Span::new(at, at + text_pre.len())
                .color(ctx.theme.preedit)
                .underline(ctx.theme.preedit),
        );
    }

    Some(ActiveCellDisplay {
        cell,
        text: content,
        spans,
        strikes,
        caret_at,
        highlights,
        caret: ctx.caret.clone(),
        leaf_key: format!(
            "leaf-{}-{}-{}",
            cell_range.start.get(),
            cell_range.end.get(),
            leaf.index
        ),
    })
}

fn callout_default_title(kind: &str) -> String {
    match kind.to_ascii_lowercase().as_str() {
        "note" => crate::i18n::tr("callout.note"),
        "tip" => crate::i18n::tr("callout.tip"),
        "important" => crate::i18n::tr("callout.important"),
        "warning" => crate::i18n::tr("callout.warning"),
        "caution" => crate::i18n::tr("callout.caution"),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => crate::i18n::tr("callout.note"),
            }
        }
    }
}

fn range_touches_reveal(range: &Range<BufferOffset>, reveal: &[Range<BufferOffset>]) -> bool {
    reveal.iter().any(|sel| {
        if sel.is_empty() {
            sel.start >= range.start && sel.start <= range.end
        } else {
            sel.start < range.end && sel.end > range.start
        }
    })
}

fn extract_fenced_code_body_with_start(
    rope: &pica_buffer::Rope,
    range: &Range<BufferOffset>,
) -> (String, BufferOffset) {
    let raw = rope.slice(range.clone()).to_string();
    let mut start_off = 0_usize;
    let mut end_off = raw.len();

    let first_line_end = raw.find('\n').map_or(raw.len(), |idx| idx + 1);
    let first_line = raw[..first_line_end].trim_end_matches(['\r', '\n']);
    if first_line.trim_start().starts_with("```") || first_line.trim_start().starts_with("~~~") {
        start_off = first_line_end;
    }

    let rest = &raw[start_off..end_off];
    let trimmed_end = rest.trim_end_matches(['\r', '\n']);
    let last_line_start = trimmed_end.rfind('\n').map_or(0, |idx| idx + 1);
    let last_line = &trimmed_end[last_line_start..];
    if !trimmed_end.is_empty()
        && (last_line.trim_start().starts_with("```") || last_line.trim_start().starts_with("~~~"))
    {
        end_off = start_off + last_line_start;
    }

    let body = raw[start_off..end_off]
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    let body_start = BufferOffset::new(range.start.get().saturating_add(start_off));
    (body, body_start)
}

/// Builds a calm, non-overlapping live RaTeX formula preview strip directly
/// beneath a revealed math block (`$$ ... $$`) or math-bearing inline leaf while
/// the caret is editing LaTeX source in Live mode.
fn build_live_math_edit_preview(
    ctx: &BlockRenderCtx<'_>,
    block_index: usize,
    leaf: &LeafSnapshot,
) -> Option<El> {
    let theme = ctx.theme;
    let key = format!("{}math-live-preview-b{block_index}", ctx.key_prefix);
    let caption = text(crate::i18n::tr("editor.math_live_preview"))
        .font(TextStyle::new(10.5, 520.0).lh(14.0))
        .color(theme.muted);

    if matches!(leaf.kind, LeafKind::MathBlock) {
        let raw = ctx
            .document
            .text()
            .slice(leaf.content_range.clone())
            .to_string();
        let body = raw
            .trim()
            .strip_prefix("$$")
            .and_then(|s| s.strip_suffix("$$"))
            .unwrap_or(raw.as_str())
            .trim();
        if body.is_empty() {
            return None;
        }
        let eq_label = ctx
            .math_block_numbers
            .get(&leaf.content_range.start.get())
            .or_else(|| ctx.math_block_numbers.get(&leaf.range.start.get()))
            .map(String::as_str);
        let rendered = block_math_element_styled_numbered(
            &ctx.host.app.islands.math,
            body,
            theme,
            &ctx.sheet,
            ctx.scale,
            eq_label,
            None,
        );
        return Some(
            col()
                .key(key)
                .w(ctx.avail_width.min(540.0))
                .max_w(ctx.avail_width)
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .child(caption)
                .child(rendered),
        );
    }

    let raw_runs: Vec<pica_editor::Run> = leaf
        .runs
        .iter()
        .map(|r| pica_editor::Run {
            range: r.range.clone(),
            style: r.style,
            class: r.class,
            link: r.link.clone(),
        })
        .collect();
    let spans = inline_math_spans(ctx.document.text(), &raw_runs);
    if spans.is_empty() {
        return None;
    }
    let math_size = ctx.sheet.inline_math_size(&leaf.kind);
    let math_color = ctx.sheet.block_for_leaf(&leaf.kind).color;
    let mut strip = row().w_full().flex_wrap().gap(10.0).items_center();
    let mut count = 0usize;
    for sp in spans {
        let body = ctx.document.text().slice(sp.body).to_string();
        let trimmed = body.trim();
        if trimmed.is_empty() {
            continue;
        }
        count += 1;
        if let Some((_, _, _, img_el)) = inline_math_box_sized(
            &ctx.host.app.islands.math,
            trimmed,
            math_size,
            math_color,
            ctx.scale,
        ) {
            strip = strip.child(
                row()
                    .px(6.0)
                    .py(3.0)
                    .radius(4.0)
                    .fill(theme.paper)
                    .items_center()
                    .child(img_el),
            );
        } else {
            strip = strip.child(
                text(trimmed.to_owned())
                    .font(TextStyle::new(12.0, 440.0).lh(16.0).mono())
                    .color(theme.muted),
            );
        }
    }
    if count == 0 {
        return None;
    }
    Some(
        col()
            .key(key)
            .w(ctx.avail_width.min(480.0))
            .max_w(ctx.avail_width)
            .px(10.0)
            .py(7.0)
            .gap(5.0)
            .child(caption)
            .child(strip),
    )
}

/// Resolves a block-relative UTF-8 offset into the active document's live
/// [`BufferOffset`] at click time so memoized blocks never capture stale offsets.
fn resolve_block_offset(
    window: &crate::state::WindowViewMut<'_>,
    block_index: usize,
    rel_offset: usize,
) -> Option<BufferOffset> {
    let id = window.active_document()?;
    let doc = window.workspace.document(id)?;
    let start = doc.syntax().top_level_range(block_index)?.start.get();
    let end = doc.text().end().get();
    Some(BufferOffset::new(start.saturating_add(rel_offset).min(end)))
}

/// Wraps a rendered leaf in Live-mode Callout cards, Blockquote left rails,
/// Bullet/Ordered/Task list gutters, nested list continuation indents, and
/// Footnote definition labels derived strictly from `pica-editor::Container`.
fn wrap_containers(
    block_index: usize,
    block_start: BufferOffset,
    leaf: &LeafSnapshot,
    inner: El,
    theme: WorkbenchTheme,
    is_live: bool,
    skip_block_container: bool,
) -> El {
    if !is_live || leaf.containers.is_empty() {
        return inner;
    }
    let mut out = inner;
    for (idx, container) in leaf.containers.iter().enumerate().rev() {
        match container {
            Container::ListItem {
                marker: ListMarker::Task { checked, at },
                first: true,
            } => {
                let rel_off = at.get().saturating_sub(block_start.get());
                let was_checked = *checked;
                let checkbox = row()
                    .key(format!("task-checkbox-b{block_index}-{rel_off}"))
                    .role("checkbox")
                    .checked(was_checked)
                    .label(if was_checked {
                        "Completed task"
                    } else {
                        "Incomplete task"
                    })
                    .size(16.0, 16.0)
                    .center()
                    .radius(4.0)
                    .fill(if was_checked {
                        theme.accent
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(
                        1.5,
                        if was_checked {
                            theme.accent
                        } else {
                            theme.muted
                        },
                    )
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(box_at) = resolve_block_offset(w, block_index, rel_off) {
                                w.toggle_task_at(box_at);
                            }
                        });
                    })
                    .child(
                        text(if was_checked { "✓" } else { "" })
                            .font(TextStyle::new(11.0, 700.0).lh(12.0))
                            .color(theme.paper),
                    );
                out = row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(el().pt(3.0).child(checkbox))
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker: ListMarker::Bullet,
                first: true,
            } => {
                let depth = leaf.containers[..idx]
                    .iter()
                    .filter(|c| matches!(c, Container::ListItem { .. }))
                    .count();
                let glyph = match depth {
                    0 => "•",
                    1 => "◦",
                    _ => "▪",
                };
                out = row()
                    .w_full()
                    .gap(4.0)
                    .items_start()
                    .child(
                        row().w(20.0).justify_center().pt(1.0).child(
                            text(glyph)
                                .font(theme.body)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker: ListMarker::Ordered { number },
                first: true,
            } => {
                out = row()
                    .w_full()
                    .gap(6.0)
                    .items_start()
                    .child(
                        row().min_w(22.0).justify_end().child(
                            text(format!("{number}."))
                                .font(theme.body)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem { first: false, .. } => {
                out = col().w_full().min_w(0.0).pl(24.0).child(out);
            }
            Container::Footnote { first: true, .. } => {
                // `pica-editor` keeps `[^id]:` editable inside the leaf text;
                // frame the footnote definition with a quiet left hairline instead
                // of rendering a duplicate `[^id]` label beside `[^id]:`.
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .py(1.0)
                    .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.75))
                    .child(out);
            }
            Container::Footnote { first: false, .. } => {
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.45))
                    .child(out);
            }
            Container::Quote if !skip_block_container => {
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(16.0)
                    .border_sides([0.0, 0.0, 0.0, 3.0], theme.rule)
                    .child(out);
            }
            Container::Callout { kind, .. } if !skip_block_container => {
                let family = CalloutFamily::from_kind(kind);
                let (accent, fill) = theme.callout_colors(family);
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .px(14.0)
                    .py(8.0)
                    .radius(8.0)
                    .fill(fill)
                    .border_sides([0.0, 0.0, 0.0, 3.0], accent)
                    .child(out);
            }
            _ => {}
        }
    }
    out
}

fn shift_spans_and_strikes(
    spans: &mut Vec<Span>,
    strikes: &mut Vec<(usize, usize, Option<Color>)>,
    at: usize,
    len: usize,
) {
    if len == 0 {
        return;
    }
    if let Ok(at_u32) = u32::try_from(at)
        && let Ok(len_u32) = u32::try_from(len)
    {
        let mut shifted = Vec::with_capacity(spans.len() + 2);
        for mut span in spans.drain(..) {
            if span.end <= at_u32 {
                shifted.push(span);
            } else if span.start >= at_u32 {
                span.start = span.start.saturating_add(len_u32);
                span.end = span.end.saturating_add(len_u32);
                shifted.push(span);
            } else {
                let mut tail = span.clone();
                span.end = at_u32;
                tail.start = at_u32.saturating_add(len_u32);
                tail.end = tail.end.saturating_add(len_u32);
                shifted.push(span);
                shifted.push(tail);
            }
        }
        *spans = shifted;
    }
    let mut shifted_strikes = Vec::with_capacity(strikes.len() + 1);
    for (s, e, color) in strikes.drain(..) {
        if e <= at {
            shifted_strikes.push((s, e, color));
        } else if s >= at {
            shifted_strikes.push((s + len, e + len, color));
        } else {
            shifted_strikes.push((s, at, color));
            shifted_strikes.push((at + len, e + len, color));
        }
    }
    *strikes = shifted_strikes;
}

#[allow(clippy::too_many_arguments)]
fn leaf_display(
    leaf: &LeafSnapshot,
    caret_buffer: Option<BufferOffset>,
    policy: ProjectionPolicy,
    selection: &Range<BufferOffset>,
    find_matches: &[(Range<BufferOffset>, bool)],
    agent_ranges: &[Range<BufferOffset>],
    leaf_diags: &[(
        usize,
        Range<BufferOffset>,
        pica_markdown::DiagnosticSeverity,
        &'static str,
        String,
    )],
    code_highlights: Option<&[(Range<BufferOffset>, Color)]>,
    inline_replacements: Vec<(Range<BufferOffset>, f32, f32, f32, El)>,
    glossary_ctx: Option<(&pica_markdown::GlossaryIndex, usize, &str, &str)>,
    preedit: Option<&str>,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
) -> LeafDisplay {
    let is_live = policy.is_rendered();
    let mut content = String::new();
    let mut spans = Vec::new();
    let mut strikes: Vec<(usize, usize, Option<Color>)> = Vec::new();
    let mut caret_at = None;
    let mut fallback_caret_after: Option<usize> = None;
    let mut fallback_caret_before: Option<usize> = None;
    let mut highlights: Vec<(Range<usize>, Color)> = Vec::new();
    let mut inline_widgets: Vec<(usize, f32, f32, f32, El)> = Vec::new();
    let mut pending_inline: Vec<_> = inline_replacements
        .into_iter()
        .map(|(r, w, h, baseline, el)| (r, Some((w, h, baseline, el))))
        .collect();
    let mut glossary_hit_counter = 0_usize;
    let host_font_sz = sheet.block_for_leaf(&leaf.kind).font.size;
    for run in &leaf.runs {
        if let Some((rep_range, slot)) = pending_inline.iter_mut().find(|(rep_range, _)| {
            rep_range.start <= run.range.start && run.range.end <= rep_range.end
        }) {
            if caret_at.is_none()
                && let Some(cb) = caret_buffer
                && cb >= rep_range.start
                && cb <= rep_range.end
            {
                caret_at = Some(content.len());
            }
            if let Some((w, h, baseline, mut el)) = slot.take() {
                let overlaps = |r: &Range<BufferOffset>| -> bool {
                    r.start < rep_range.end && r.end > rep_range.start
                };
                let tint = find_matches
                    .iter()
                    .find(|(mr, _)| overlaps(mr))
                    .map(|(_, active)| {
                        if *active {
                            theme.find_active
                        } else {
                            theme.find_match
                        }
                    })
                    .or_else(|| {
                        (preedit.is_none() && overlaps(selection)).then_some(theme.selection)
                    })
                    .or_else(|| {
                        agent_ranges
                            .iter()
                            .any(overlaps)
                            .then_some(theme.agent_highlight)
                    })
                    .or_else(|| {
                        leaf_diags
                            .iter()
                            .find(|(_, dr, _, _, _)| overlaps(dr))
                            .map(|(_, _, sev, _, _)| severity_color(*sev, theme).alpha(0.14))
                    });
                if let Some(bg_tint) = tint {
                    el = el.fill(bg_tint).radius(3.0);
                }
                inline_widgets.push((content.len(), w, h, baseline, el));
            }
            continue;
        }
        let start = content.len();
        content.push_str(&run.text);
        let end = content.len();
        if end > start {
            spans.push(run_span(run, start..end, &leaf.kind, theme, sheet, is_live));
            if run.style.contains(RunStyle::STRIKETHROUGH) && !run.style.contains(RunStyle::SYNTAX)
            {
                let sk_color = sheet.strikethrough.color.unwrap_or(theme.muted);
                strikes.push((start, end, Some(sk_color)));
            }
            if let Some((gl, blk_idx, key_pfx, wkey)) = glossary_ctx {
                let skip_style = RunStyle::CODE
                    | RunStyle::MATH
                    | RunStyle::LINK
                    | RunStyle::IMAGE
                    | RunStyle::HTML
                    | RunStyle::SYNTAX
                    | RunStyle::FOOTNOTE_REF;
                if !run.style.intersects(skip_style) {
                    for m in gl.find_term_matches(&run.text) {
                        let s_off = start + m.start;
                        let e_off = start + m.end;
                        spans.push(Span::new(s_off, e_off).underline(theme.accent.alpha(0.58)));
                        let entry = &gl.entries[m.entry_index];
                        let anchor = format!(
                            "{key_pfx}glossary-term-b{blk_idx}-l{}-{glossary_hit_counter}",
                            leaf.index
                        );
                        glossary_hit_counter += 1;
                        let wkey_cb = wkey.to_owned();
                        let (tw, th, trigger) = crate::definitions::glossary_trigger_widget::<
                            WorkbenchState,
                        >(
                            anchor,
                            entry,
                            host_font_sz,
                            theme,
                            move |s, pop, _| {
                                if let Some(w) = s.windows.get_mut(&wkey_cb) {
                                    toggle_definition_popover(&mut w.sub.definition_popover, pop);
                                }
                            },
                        );
                        inline_widgets.push((e_off, tw, th, th * 0.85, trigger));
                    }
                }
            }
            if let Some(code_spans) = code_highlights {
                for (buf_range, color) in code_spans {
                    let ov_start = buf_range.start.max(run.range.start);
                    let ov_end = buf_range.end.min(run.range.end);
                    if ov_start < ov_end {
                        let s_off = start + (ov_start.get() - run.range.start.get());
                        let e_off = start + (ov_end.get() - run.range.start.get());
                        if e_off <= end {
                            spans.push(Span::new(s_off, e_off).color(*color).mono());
                        }
                    }
                }
            }
        }
        if caret_at.is_none()
            && let Some(cb) = caret_buffer
        {
            if cb >= run.range.start && cb <= run.range.end {
                let delta = (cb.get() - run.range.start.get()).min(end - start);
                let mut at = start + delta;
                while at > start && !content.is_char_boundary(at) {
                    at -= 1;
                }
                caret_at = Some(at);
            } else if cb > run.range.end {
                fallback_caret_after = Some(end);
            } else if fallback_caret_before.is_none() {
                fallback_caret_before = Some(start);
            }
        }
        let map_buf_range = |range: &Range<BufferOffset>| -> Option<Range<usize>> {
            if range.start >= range.end {
                return None;
            }
            let ov_start = range.start.max(run.range.start);
            let ov_end = range.end.min(run.range.end);
            if ov_start < ov_end {
                let s = start + (ov_start.get() - run.range.start.get());
                let e = start + (ov_end.get() - run.range.start.get());
                if e <= end { Some(s..e) } else { None }
            } else {
                None
            }
        };
        if preedit.is_none()
            && let Some(sel) = map_buf_range(selection)
        {
            highlights.push((sel, theme.selection));
        }
        for (match_range, is_active) in find_matches {
            if let Some(m) = map_buf_range(match_range) {
                highlights.push((
                    m,
                    if *is_active {
                        theme.find_active
                    } else {
                        theme.find_match
                    },
                ));
            }
        }
        for agent_range in agent_ranges {
            if let Some(a) = map_buf_range(agent_range) {
                highlights.push((a, theme.agent_highlight));
            }
        }
        for (_, diag_range, severity, _, _) in leaf_diags {
            if let Some(d) = map_buf_range(diag_range) {
                let sev_color = severity_color(*severity, theme);
                spans.push(Span::new(d.start, d.end).underline(sev_color));
                highlights.push((d, sev_color.alpha(0.10)));
            }
        }
    }
    if policy.is_read_only() {
        caret_at = None;
    } else if caret_buffer.is_some() && caret_at.is_none() {
        caret_at = fallback_caret_after
            .or(fallback_caret_before)
            .or(Some(content.len()));
    }
    let preedit_start = caret_at.and_then(|at| {
        preedit.map(|text| {
            content.insert_str(at, text);
            at
        })
    });
    if let Some(start) = preedit_start {
        let len = preedit.map_or(0, str::len);
        shift_spans_and_strikes(&mut spans, &mut strikes, start, len);
        let end = start + len;
        spans.push(
            Span::new(start, end)
                .color(theme.preedit)
                .underline(theme.preedit),
        );
    }
    LeafDisplay {
        text: content,
        spans,
        strikes,
        caret_at,
        highlights,
        inline_widgets,
    }
}

/// Scans all CST `SyntaxKind::MathBlock` nodes in document order to compute
/// automatic equation numbers `(1)`, `(2)`, `(3)`..., honoring explicit
/// `\tag{...}` / `\tag*{...}` commands when present.
fn collect_math_block_numbers(
    rope: &pica_buffer::Rope,
    syntax: &pica_markdown::SyntaxTree,
) -> std::collections::BTreeMap<usize, String> {
    let mut map = std::collections::BTreeMap::new();
    let mut next_num: usize = 1;
    let mut stack = vec![syntax.root()];
    while let Some(node) = stack.pop() {
        if node.kind() == pica_markdown::SyntaxKind::MathBlock {
            let raw = rope.slice(node.range());
            let label = if let Some(explicit) = extract_latex_tag(raw.as_ref()) {
                explicit
            } else {
                let num = format!("({next_num})");
                next_num += 1;
                num
            };
            map.insert(node.range().start.get(), label);
            continue;
        }
        let children: Vec<_> = node.children().collect();
        for child in children.into_iter().rev() {
            if let pica_markdown::RedElement::Node(child_node) = child {
                stack.push(child_node);
            }
        }
    }
    map
}

fn extract_latex_tag(raw: &str) -> Option<String> {
    let (starred, idx) = if let Some(i) = raw.find("\\tag*{") {
        (true, i + "\\tag*{".len())
    } else {
        (false, raw.find("\\tag{")? + "\\tag{".len())
    };
    let rest = raw.get(idx..)?;
    let close = rest.find('}')?;
    let inner = rest[..close].trim();
    if inner.is_empty() {
        return None;
    }
    if starred {
        Some(inner.to_owned())
    } else {
        Some(format!("({inner})"))
    }
}

/// Formats right-aligned tabular line numbers for a code block or Source leaf.
#[allow(clippy::too_many_arguments)]
fn build_line_numbers_column(
    key: String,
    lines: &[String],
    font: TextStyle,
    color: Color,
    border_color: Color,
    bg_color: Color,
    min_width: f32,
    pad_y: f32,
) -> El {
    let max_chars = lines
        .iter()
        .map(|s| s.chars().count())
        .max()
        .unwrap_or(1)
        .max(2);
    let gutter_w = ((max_chars as f32) * (font.size * 0.62) + 18.0).max(min_width);
    let joined = lines
        .iter()
        .map(|s| format!("{s:>max_chars$}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut col_el = col()
        .key(key)
        .w(gutter_w)
        .shrink_by(0.0)
        .pr(10.0)
        .pl(6.0)
        .py(pad_y)
        .items_end()
        .border_sides([0.0, 1.0, 0.0, 0.0], border_color);
    if bg_color.a > 0.0 {
        col_el = col_el.fill(bg_color);
    }
    col_el.child(text(joined).font(font).color(color).a11y_hidden())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn leaf_element(
    key_prefix: &str,
    block_index: usize,
    leaf: &LeafSnapshot,
    display: LeafDisplay,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    is_live: bool,
    leaf_revealed: bool,
    in_quote: bool,
    caret: CaretDisplay,
    leaf_diags: &[(
        usize,
        Range<BufferOffset>,
        pica_markdown::DiagnosticSeverity,
        &'static str,
        String,
    )],
    window_key: Option<&str>,
    code_copy: Option<(DocumentId, String, bool)>,
    source_start_line: Option<usize>,
) -> El {
    let LeafDisplay {
        text: content,
        spans,
        strikes,
        caret_at,
        highlights,
        inline_widgets,
    } = display;
    let content_line_count = content.bytes().filter(|&b| b == b'\n').count() + 1;
    let revealed_fence_lines: Vec<String> =
        if is_live && leaf_revealed && matches!(leaf.kind, LeafKind::CodeBlock { .. }) {
            let raw_lines: Vec<&str> = content.split('\n').collect();
            let last_idx = raw_lines.len().saturating_sub(1);
            let starts_fence = raw_lines.first().is_some_and(|l| {
                l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~")
            });
            let ends_fence = last_idx > 0
                && raw_lines.last().is_some_and(|l| {
                    l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~")
                });
            let mut line_num = 1_usize;
            raw_lines
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    if (i == 0 && starts_fence) || (i == last_idx && ends_fence) {
                        "·".to_owned()
                    } else {
                        let s = line_num.to_string();
                        line_num += 1;
                        s
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
    let block_box = if is_live && in_quote && matches!(leaf.kind, LeafKind::Paragraph) {
        sheet.quote
    } else {
        sheet.block_for_leaf(&leaf.kind)
    };
    let font = leaf_font(leaf, is_live, in_quote, theme, sheet);
    let text_color = if is_live { block_box.color } else { theme.ink };
    let label = format!("Markdown {:?}: {}", leaf.kind, content);
    let leaf_k = format!(
        "{key_prefix}{}",
        crate::document::indexed_leaf_key(block_index, leaf.index)
    );
    let is_live_code_block = is_live && matches!(leaf.kind, LeafKind::CodeBlock { .. });
    let is_nonwrapping_source = source_start_line.is_some()
        && content_line_count > 1
        && matches!(
            leaf.kind,
            LeafKind::CodeBlock { .. }
                | LeafKind::MathBlock
                | LeafKind::Frontmatter
                | LeafKind::Table
                | LeafKind::HtmlBlock
        );
    let mut element = text(content)
        .key(leaf_k.clone())
        .label(label)
        .font(font)
        .color(text_color)
        .w_full()
        .spans(spans)
        .strikes(strikes);
    // Preserve 1:1 visual alignment with line-number gutters for Live code blocks
    // and structured multi-line Source blocks (code, math, frontmatter, tables, HTML)
    // by scrolling horizontally, while prose paragraphs soft-wrap naturally.
    if !is_live_code_block && !is_nonwrapping_source {
        element = element.wrap_anywhere();
    }
    for (at, w, h, baseline, widget) in inline_widgets {
        element = element.inline(at, InlineBox::new(w, h).baseline(baseline), widget);
    }
    if let Some(at) = caret_at
        && let CaretDisplay::Visible {
            blink_on,
            live_fill,
            onscreen,
        } = caret
    {
        let (slot, bar) = caret_slot(theme, font, blink_on, &live_fill, onscreen);
        element = element.inline(at, slot, bar);
    }
    for (range, color) in highlights {
        element = element.text_highlight(TextHighlight::new(range, color));
    }

    let mut out = if is_live && let LeafKind::CodeBlock { language } = &leaf.kind {
        let cb = sheet.code_block;
        let mut card = col()
            .w_full()
            .radius(cb.radius)
            .clip_rounded(cb.radius)
            .fill(cb.background.unwrap_or(theme.sunken))
            .border(1.0, cb.accent_color);
        let lang_label = language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("code");
        let mut header = row()
            .w_full()
            .px(cb.padding_x)
            .py(5.0)
            .items_center()
            .justify_between()
            .fill(theme.ink.alpha(0.02))
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.4))
            .child(
                text(lang_label.to_owned())
                    .font(TextStyle::new(11.0, 520.0).lh(14.0).mono())
                    .color(theme.muted),
            );
        if let Some((doc_id, copy_body, is_copied)) = code_copy {
            let copy_label = if is_copied {
                crate::i18n::tr("editor.copied_code")
            } else {
                crate::i18n::tr("editor.copy_code")
            };
            let copy_btn = row()
                .key(format!("{key_prefix}code-copy-btn-b{block_index}"))
                .role("button")
                .label(copy_label.clone())
                .focusable(true)
                .h(20.0)
                .px(7.0)
                .items_center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if is_copied {
                    theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
                } else {
                    Color::TRANSPARENT
                })
                .hover(theme.hover)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    tx.copy(copy_body.clone());
                    let until = tx.clock() + 1.6;
                    let wkey = WorkbenchState::event_key(tx).to_owned();
                    if let Some(w) = s.windows.get_mut(&wkey) {
                        w.copied_code_block = Some((doc_id, block_index, until));
                    }
                    tx.wake_at(until);
                })
                .child(
                    text(copy_label)
                        .font(TextStyle::new(10.5, if is_copied { 580.0 } else { 460.0 }).lh(14.0))
                        .color(if is_copied { theme.accent } else { theme.muted })
                        .a11y_hidden(),
                );
            header = header.child(copy_btn);
        }
        card = card.child(header);
        let code_line_labels: Vec<String> = if leaf_revealed && !revealed_fence_lines.is_empty() {
            revealed_fence_lines
        } else {
            (1..=content_line_count).map(|n| n.to_string()).collect()
        };
        let gutter = build_line_numbers_column(
            format!("{key_prefix}code-line-gutter-b{block_index}-{}", leaf.index),
            &code_line_labels,
            font,
            theme.muted.alpha(0.60),
            theme.rule.alpha(0.38),
            theme.ink.alpha(0.015),
            34.0,
            cb.padding_y,
        );
        let code_body = el()
            .key(format!("code-scroll-x-{leaf_k}"))
            .grow(1.0)
            .min_w(0.0)
            .px(cb.padding_x)
            .py(cb.padding_y)
            .scroll_x()
            .child(element);
        let body = row().w_full().min_w(0.0).child(gutter).child(code_body);
        card.child(body)
    } else if is_live && let LeafKind::Heading { level } = leaf.kind {
        let hb = sheet.heading(level);
        let clamped_level = level.clamp(1, 6);
        let level_label = format!("H{clamped_level}");
        let badge_h = 16.0_f32;
        let top_pad = ((hb.font.line_px() - badge_h) * 0.5).max(0.0);
        let (badge_fill, badge_border, badge_ink) =
            theme.heading_badge_colors(clamped_level, leaf_revealed);
        let mut badge_pill = row()
            .key(format!("heading-level-{block_index}-{}", leaf.index))
            .role("note")
            .label(format!("Heading level {clamped_level}"))
            .w(24.0)
            .h(badge_h)
            .center()
            .radius(4.0)
            .fill(badge_fill)
            .border(1.0, badge_border)
            .child(
                text(level_label)
                    .font(TextStyle::new(9.5, 620.0).lh(12.0).mono())
                    .color(badge_ink)
                    .a11y_hidden(),
            );
        if let Some(wkey) = window_key {
            let wkey_cb = wkey.to_owned();
            let focus_off = leaf.content_range.start;
            badge_pill = badge_pill
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    use crate::state::WindowHost as _;
                    let _ = s.route(&wkey_cb, |w| {
                        w.select_buffer_range(focus_off..focus_off, false);
                    });
                    tx.focus(EDITOR_KEY, false);
                });
        }
        let heading_row = row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(8.0)
            .child(col().pt(top_pad).shrink_by(0.0).child(badge_pill))
            .child(col().grow(1.0).min_w(0.0).child(element));
        let mut box_el = col()
            .key(format!("heading-frame-{block_index}-{}", leaf.index))
            .w_full()
            .min_w(0.0);
        if hb.padding_x > 0.0 {
            box_el = box_el.px(hb.padding_x);
        }
        if hb.padding_y > 0.0 {
            box_el = box_el.py(hb.padding_y);
        } else if hb.border_bottom > 0.0 {
            box_el = box_el.pb(8.0);
        }
        if let Some(bg) = hb.background {
            box_el = box_el.fill(bg).radius(hb.radius);
        }
        if hb.border_left > 0.0 || hb.border_bottom > 0.0 {
            box_el = box_el.border_sides(
                [0.0, 0.0, hb.border_bottom, hb.border_left],
                hb.accent_color,
            );
        }
        box_el.child(heading_row)
    } else if is_live
        && !in_quote
        && matches!(leaf.kind, LeafKind::Paragraph)
        && (block_box.background.is_some()
            || block_box.border_left > 0.0
            || block_box.padding_x > 0.0
            || block_box.padding_y > 0.0)
    {
        let mut p = col()
            .w_full()
            .px(block_box.padding_x)
            .py(block_box.padding_y)
            .radius(block_box.radius);
        if let Some(bg) = block_box.background {
            p = p.fill(bg);
        }
        if block_box.border_left > 0.0 {
            p = p.border_sides(
                [0.0, 0.0, 0.0, block_box.border_left],
                block_box.accent_color,
            );
        }
        p.child(element)
    } else if let Some(start_line) = source_start_line {
        let line_labels: Vec<String> = (start_line..start_line + content_line_count)
            .map(|n| n.to_string())
            .collect();
        let gutter_color = if caret_at.is_some() {
            theme.ink.alpha(0.82)
        } else {
            theme.muted.alpha(0.62)
        };
        let gutter = build_line_numbers_column(
            format!(
                "{key_prefix}source-line-gutter-b{block_index}-{}",
                leaf.index
            ),
            &line_labels,
            font,
            gutter_color,
            theme.rule.alpha(0.42),
            Color::TRANSPARENT,
            40.0,
            0.0,
        );
        let source_body = if is_nonwrapping_source {
            el().key(format!("source-scroll-x-{leaf_k}"))
                .grow(1.0)
                .min_w(0.0)
                .scroll_x()
                .child(element)
        } else {
            col().grow(1.0).min_w(0.0).child(element)
        };
        row()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(gutter)
            .child(source_body)
    } else {
        element
    };
    if !leaf_diags.is_empty()
        && let Some(wkey) = window_key
    {
        let mut diag_row = row()
            .w_full()
            .min_w(0.0)
            .justify_start()
            .flex_wrap()
            .gap(6.0)
            .items_center()
            .pt(3.0);
        for &(diag_idx, ref _diag_range, severity, code, ref msg) in leaf_diags {
            let anchor = format!("diag-squiggle-{leaf_k}-{diag_idx}");
            let anchor_cb = anchor.clone();
            let wkey_cb = wkey.to_owned();
            let sev_color = severity_color(severity, theme);
            diag_row = diag_row.child(
                row()
                    .key(anchor)
                    .role("button")
                    .label(format!("{code}: {msg}"))
                    .max_w(440.0)
                    .min_w(0.0)
                    .gap(6.0)
                    .px(7.0)
                    .py(2.0)
                    .radius(4.0)
                    .items_center()
                    .fill(sev_color.alpha(if theme.dark { 0.13 } else { 0.08 }))
                    .cursor(Cursor::Pointer)
                    .hover_fill(sev_color.alpha(if theme.dark { 0.22 } else { 0.15 }))
                    .on_press_tx(move |s: &mut WorkbenchState, _| {
                        if let Some(w) = s.windows.get_mut(&wkey_cb) {
                            w.sub.quickfix_popover = Some(QuickFixPopover {
                                anchor_key: anchor_cb.clone(),
                                diagnostic_index: diag_idx,
                            });
                        }
                    })
                    .child(diagnostic_squiggle(14.0, severity, theme).shrink_by(0.0))
                    .child(
                        text(msg.clone())
                            .font(TextStyle::new(11.0, 480.0).lh(14.0))
                            .color(sev_color)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    ),
            );
        }
        out = col()
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .child(out)
            .child(diag_row);
    }
    out
}

/// Builds a zero-advance keyed inline slot and an unclipped pinned 2 pt caret bar.
///
/// The inline box reserves `0.0` horizontal width and `font.size` height centered
/// on the glyph metrics (`InlineAlign::TextCenter`), so mounting or moving the
/// caret never shifts glyphs horizontally or expands line height. Blinking drives
/// `live_fill` (`theme.accent` ↔ `Color::TRANSPARENT`) directly without rebuilding
/// `view()`, and `on_visible_any` pauses offscreen blink wakeups.
pub(crate) fn caret_slot(
    theme: WorkbenchTheme,
    font: TextStyle,
    blink_on: bool,
    live_fill: &rune::Live<Color>,
    onscreen: std::rc::Rc<std::cell::Cell<bool>>,
) -> (InlineBox, El) {
    let slot_h = font.size.max(1.0);
    let caret_h = (font.size * 1.2).min(font.line_px()).max(slot_h);
    let top_offset = -((caret_h - slot_h) * 0.5);
    let fill = if blink_on {
        theme.accent
    } else {
        Color::TRANSPARENT
    };
    let slot = InlineBox::new(0.0, slot_h).align(InlineAlign::TextCenter);
    let bar = el()
        .key(EDITOR_CARET)
        .motion(rune::Spring::NONE)
        .size(2.0, caret_h)
        .pin(Some(0.0), Some(top_offset), None, None)
        .radius(1.0)
        .fill(fill)
        .live_fill(live_fill)
        .on_visible_any(move |visible, tx| {
            onscreen.set(visible);
            tx.live_only();
        })
        .ime_cursor()
        .a11y_hidden();
    let wrapper = el()
        .key("editor-caret-slot")
        .motion(rune::Spring::NONE)
        .size(0.0, slot_h)
        .child(bar)
        .a11y_hidden();
    (slot, wrapper)
}

fn leaf_font(
    leaf: &LeafSnapshot,
    is_live: bool,
    in_quote: bool,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
) -> TextStyle {
    if !is_live {
        return theme.source;
    }
    match leaf.kind {
        LeafKind::Heading { level } => sheet.heading(level).font,
        LeafKind::CodeBlock { .. } | LeafKind::Frontmatter | LeafKind::HtmlBlock => {
            sheet.code_block.font
        }
        LeafKind::Paragraph if in_quote => sheet.quote.font,
        _ => sheet.paragraph.font,
    }
}

fn run_span(
    run: &TextRun,
    range: Range<usize>,
    kind: &LeafKind,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    is_live: bool,
) -> Span {
    let mut span = Span::new(range.start, range.end);
    let host_box = sheet.block_for_leaf(kind);
    let host_size = if is_live {
        host_box.font.size
    } else {
        theme.source.size
    };
    let host_lh = if is_live {
        host_box.font.line_px()
    } else {
        theme.source.line_px()
    };

    if run.style.contains(RunStyle::STRONG) && !run.style.contains(RunStyle::SYNTAX) {
        let st = sheet.strong;
        span = span.weight(st.weight.unwrap_or(680.0));
        if is_live {
            if let Some(color) = st.color {
                span = span.color(color);
            }
            if (st.font_scale - 1.0).abs() > 0.005 {
                span = span.size(st.resolved_size(host_size));
            }
            if st.italic {
                span = span.italic();
            }
            if st.underline {
                span = span.underline(st.color.unwrap_or(theme.ink));
            }
            if let Some(bg) = st.background {
                span = span.bg(bg, st.safe_radius(host_lh));
            }
        }
    } else if matches!(kind, LeafKind::Heading { .. }) {
        span = span.bold();
    }

    if run.style.contains(RunStyle::EMPHASIS) && !run.style.contains(RunStyle::SYNTAX) {
        let em = sheet.emphasis;
        if em.italic {
            span = span.italic();
        }
        if is_live {
            if let Some(weight) = em.weight {
                span = span.weight(weight);
            }
            if let Some(color) = em.color {
                span = span.color(color);
            }
            if (em.font_scale - 1.0).abs() > 0.005 {
                span = span.size(em.resolved_size(host_size));
            }
            if let Some(bg) = em.background {
                span = span.bg(bg, em.safe_radius(host_lh));
            }
        }
    } else if run.style.contains(RunStyle::EMPHASIS) {
        span = span.italic();
    }

    if run.style.contains(RunStyle::CODE)
        || run.style.contains(RunStyle::MATH)
        || run.style.contains(RunStyle::HTML)
    {
        span = span.mono();
        if is_live
            && !matches!(kind, LeafKind::CodeBlock { .. })
            && run.style.contains(RunStyle::CODE)
            && !run.style.contains(RunStyle::SYNTAX)
        {
            let ic = sheet.inline_code;
            span = span.size(ic.resolved_size(host_size));
            if let Some(weight) = ic.weight {
                span = span.weight(weight);
            }
            if let Some(color) = ic.color {
                span = span.color(color);
            }
            if let Some(bg) = ic.background {
                span = span.bg(bg, ic.safe_radius(host_lh));
            }
        }
    }
    if run.style.contains(RunStyle::FOOTNOTE_REF) && !run.style.contains(RunStyle::SYNTAX) {
        span = span
            .size((host_size * 0.80).max(10.0))
            .weight(600.0)
            .color(theme.accent);
        if is_live {
            span = span.bg(theme.accent.alpha(0.12), 2.0);
        }
    } else if (run.style.contains(RunStyle::SUPERSCRIPT) || run.style.contains(RunStyle::SUBSCRIPT))
        && !run.style.contains(RunStyle::SYNTAX)
    {
        span = span.size((host_size * 0.82).max(10.0));
    }
    if run.style.contains(RunStyle::LINK) {
        let lk = sheet.link;
        let lk_color = lk.color.unwrap_or(theme.accent);
        span = span.color(lk_color);
        if lk.underline {
            span = span.underline(lk_color);
        }
        if let Some(bg) = lk.background {
            span = span.bg(bg, lk.safe_radius(host_lh));
        }
    } else if !run.style.contains(RunStyle::FOOTNOTE_REF) {
        let color = match run.class {
            TokenClass::Text | TokenClass::Heading | TokenClass::Table | TokenClass::Code => None,
            TokenClass::Marker | TokenClass::Delimiter | TokenClass::LinkTarget => {
                Some(theme.muted)
            }
            TokenClass::Math | TokenClass::Link => Some(theme.accent),
            TokenClass::Frontmatter | TokenClass::Html => Some(theme.preedit),
        };
        if let Some(color) = color {
            span = span.color(color);
        }
    }
    if run.style.contains(RunStyle::STRIKETHROUGH) && !run.style.contains(RunStyle::SYNTAX) {
        let sk = sheet.strikethrough;
        span = span.color(sk.color.unwrap_or(theme.muted));
    }
    if run.style.contains(RunStyle::HIGHLIGHT) && !run.style.contains(RunStyle::SYNTAX) {
        let hl = sheet.highlight;
        if is_live {
            if let Some(color) = hl.color {
                span = span.color(color);
            }
            if let Some(weight) = hl.weight {
                span = span.weight(weight);
            }
            if (hl.font_scale - 1.0).abs() > 0.005 {
                span = span.size(hl.resolved_size(host_size));
            }
            if hl.italic {
                span = span.italic();
            }
            if hl.underline {
                span = span.underline(hl.color.unwrap_or(theme.ink));
            }
            if let Some(bg) = hl.background {
                span = span.bg(bg, hl.safe_radius(host_lh));
            }
        } else if let Some(bg) = hl.background {
            span = span.bg(bg.alpha(0.55), 2.0);
        }
    }
    if run.style.contains(RunStyle::SYNTAX) {
        span = span.color(theme.muted);
    }
    span
}

fn document_key(id: DocumentId) -> String {
    format!("{id:?}")
}
fn tab_item_key(id: DocumentId) -> String {
    format!("tab-item-{}", document_key(id))
}
fn tab_key(id: DocumentId) -> String {
    format!("tab-{}", document_key(id))
}
fn tab_dirty_key(id: DocumentId) -> String {
    format!("tab-dirty-{}", document_key(id))
}
fn close_key(id: DocumentId) -> String {
    format!("close-{}", document_key(id))
}
fn block_key(id: DocumentId, index: usize) -> String {
    format!("block-{}-{index}", document_key(id))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime};
    use std::fs;
    use tempfile::TempDir;

    use crate::state::WorkbenchState;

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open_for_tests(&root).unwrap();
        (temp, state)
    }

    fn write(temp: &TempDir, relative: &str, contents: &str) {
        let path = temp.path().join("workspace").join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn runtime(state: WorkbenchState) -> Runtime<WorkbenchState> {
        let mut runtime = Runtime::new(state, view, (900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<WorkbenchState>, key: &str) -> ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    fn has_key(runtime: &Runtime<WorkbenchState>, key: &str) -> bool {
        runtime
            .elements()
            .iter()
            .any(|element| element.key.as_deref() == Some(key))
    }

    #[test]
    fn empty_workspace_invites_writing() {
        let (_temp, state) = workspace();
        let runtime = runtime(state);
        assert!(
            !has_key(&runtime, "app-header"),
            "titlebar should not display redundant brand text"
        );
        assert!(has_key(&runtime, crate::window::TITLEBAR_SIDEBAR_KEY));
        assert_eq!(
            element(&runtime, "empty-title").text.as_deref(),
            Some("A clear page, when you’re ready")
        );
        assert_eq!(
            element(&runtime, "empty-message").text.as_deref(),
            Some("Open a Markdown document from the workspace to start writing.")
        );
    }

    #[test]
    fn semantic_tabs_switch_and_close_with_pointer_events_preserving_unicode() {
        let (temp, mut state) = workspace();
        write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n");
        write(
            &temp,
            "nested/second.markdown",
            "# Second\n\nNested 中文 🙂\n",
        );
        let first = state.open_markdown("第一篇.md").unwrap();
        let second = state.open_markdown("nested/second.markdown").unwrap();
        let mut runtime = runtime(state);
        assert_eq!(element(&runtime, &tab_key(second)).role, "tab");
        assert_eq!(
            element(&runtime, &close_key(second)).label.as_deref(),
            Some("Close nested/second.markdown")
        );
        assert!(has_key(&runtime, &block_key(second, 0)));
        assert!(element(&runtime, EDITOR_KEY).focusable);

        runtime.click(&tab_key(first));
        assert_eq!(runtime.state.active_document(), Some(first));
        assert!(element(&runtime, EDITOR_KEY).focused);
        assert!(has_key(&runtime, &block_key(first, 0)));
        let removed = block_key(second, 0);
        assert!(runtime.find(&removed).is_none());
        assert!(
            runtime
                .elements()
                .iter()
                .filter(|element| element.key.as_deref() == Some(removed.as_str()))
                .all(|element| element.exiting && element.inert)
        );
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!has_key(&runtime, &removed));

        runtime.click(&close_key(first));
        assert_eq!(runtime.state.active_document(), Some(second));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!has_key(&runtime, &tab_key(first)));
        assert_eq!(
            runtime.state.document_text(second).as_deref(),
            Some("# Second\n\nNested 中文 🙂\n")
        );
        runtime.click(&close_key(second));
        assert_eq!(runtime.state.active_document(), None);
        assert_eq!(
            element(&runtime, "empty-title").text.as_deref(),
            Some("A clear page, when you’re ready")
        );
    }

    #[test]
    fn dirty_close_keeps_tab_and_surfaces_save_direction() {
        let (temp, mut state) = workspace();
        // Ask about unsaved tabs rather than silently autosaving before prompt.
        state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
        assert!(
            state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .unwrap()
                .settings_panel
                .save()
        );
        write(&temp, "draft.md", "draft");
        let id = state.open_markdown("draft.md").unwrap();
        state.insert_text("edited");
        let mut runtime = runtime(state);
        runtime.click(&close_key(id));
        assert_eq!(runtime.state.active_document(), Some(id));
        assert_eq!(
            element(&runtime, "status-message").text.as_deref(),
            Some("save changes before closing: draft.md")
        );
        assert_eq!(element(&runtime, "document-status").role, "status");
        assert!(
            runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .unsaved_prompt
                .is_some(),
            "dirty tab close must open the Save / Don't Save / Cancel prompt"
        );
    }

    #[test]
    fn command_palette_shortcut_filters_and_executes_in_the_originating_window() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "first 中文🙂");
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.key(KeyEvent {
            key: Key::Command('p'),
            mods: Mods {
                cmd: true,
                ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
                shift: true,
                ..Mods::default()
            },
        });
        runtime.frame(1.0 / 60.0);
        assert!(has_key(&runtime, crate::commands::PALETTE_KEY));
        assert!(element(&runtime, crate::commands::QUERY_KEY).focused);

        runtime.key(Key::Text("实时".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.projection(),
            Some(ProjectionPolicy::LiveWysiwyg)
        );
        assert_eq!(
            runtime.state.document_text(id).as_deref(),
            Some("first 中文🙂")
        );
    }

    #[test]
    fn palette_quit_command_checks_shared_dirty_windows_before_quitting() {
        let (temp, mut state) = workspace();
        state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
        assert!(
            state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .unwrap()
                .settings_panel
                .save()
        );
        write(&temp, "note.md", "before");
        state.open_markdown("note.md").unwrap();
        state.insert_text("draft ");
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("退出".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.click(&crate::commands::row_key(crate::commands::CommandId::Quit));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.quitted());
        assert!(runtime.state.is_dirty());
        // A refused quit surfaces through the window's close notice and opens the
        // Save / Don't Save / Cancel modal.
        assert_eq!(
            element(&runtime, "status-message").text.as_deref(),
            Some("Save unsaved changes in note.md before closing this window."),
            "quit command did not preserve the dirty-close notice; palette state: {:#?}",
            runtime
                .elements()
                .into_iter()
                .map(|element| element.key)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            runtime.shell_request, None,
            "a refused quit must not issue a quit request"
        );
        assert!(has_key(&runtime, "unsaved-prompt-cancel"));
        runtime.click("unsaved-prompt-cancel");
        runtime.frame(1.0 / 60.0);

        runtime.state.save_active().unwrap();
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("退出".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.click(&crate::commands::row_key(crate::commands::CommandId::Quit));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        // `Tx::quit` leaves a pending quit request for the native driver to
        // consume; the headless runtime exposes it rather than completing the
        // quit itself.
        assert_eq!(runtime.shell_request, Some(rune::el::Shell::Quit));
    }

    #[test]
    fn live_projection_control_uses_the_pica_projection() {
        let (temp, mut state) = workspace();
        write(&temp, "live.md", "before *强调🙂* after");
        state.open_markdown("live.md").unwrap();
        let mut runtime = runtime(state);
        assert_eq!(
            runtime.state.projection(),
            Some(ProjectionPolicy::RawSource)
        );
        runtime.click("projection-live");
        assert_eq!(
            runtime.state.projection(),
            Some(ProjectionPolicy::LiveWysiwyg)
        );
        assert_eq!(
            element(&runtime, "projection-live").label.as_deref(),
            Some("Live preview, selected")
        );
        assert!(has_key(&runtime, EDITOR_CARET));
    }

    /// Drives frames until `probe` holds or the deadline passes. Background
    /// search/outline workers report through each frame's poll.
    fn wait_for(
        runtime: &mut Runtime<WorkbenchState>,
        probe: impl Fn(&Runtime<WorkbenchState>) -> bool,
    ) -> bool {
        for _ in 0..1000 {
            runtime.frame(1.0 / 60.0);
            if probe(runtime) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        false
    }

    fn wait_for_window(
        runtime: &mut Runtime<WorkbenchState>,
        key: &str,
        probe: impl Fn(&Runtime<WorkbenchState>, &str) -> bool,
    ) -> bool {
        for _ in 0..1000 {
            let done = runtime
                .with_window(key, |window| {
                    window.frame(1.0 / 60.0);
                    probe(window, key)
                })
                .unwrap_or(false);
            if done {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        false
    }

    #[test]
    fn palette_workspace_search_opens_the_panel_and_results_jump_to_the_hit() {
        let (temp, mut state) = workspace();
        write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n");
        write(
            &temp,
            "nested/second.md",
            "# Second\r\n\r\nRUNE elsewhere\r\n",
        );
        let first = state.open_markdown("第一篇.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("workspace".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        // The palette command opened this window's search section and focused
        // its native query field.
        assert!(runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);
        assert!(has_key(&runtime, crate::workspace_search::SEARCH_KEY));
        assert!(element(&runtime, crate::workspace_search::SEARCH_FIELD_KEY).focused);

        // Typing schedules a worker; its result publishes through the poll.
        runtime.key(Key::Text("RUNE".to_owned()).into());
        let ready = wait_for(&mut runtime, |runtime| {
            element(runtime, crate::workspace_search::SEARCH_STATUS_KEY)
                .text
                .as_deref()
                == Some("2 matches in 2 files")
        });
        assert!(ready, "search results did not publish");

        // Activating a hit opens its document at the captured UTF-8 range.
        let hit_key = runtime
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .find(|key| key.starts_with("search-hit-"))
            .expect("a rendered search hit");
        runtime.click(&hit_key);
        runtime.frame(1.0 / 60.0);
        let active = runtime.state.active_document().unwrap();
        assert_ne!(active, first);
        assert_eq!(
            runtime
                .state
                .document_path(active)
                .map(pica_workspace::WorkspacePath::as_str),
            Some("nested/second.md")
        );
        assert_eq!(runtime.state.selected_text().as_deref(), Some("RUNE"));
        assert!(element(&runtime, EDITOR_KEY).focused);
    }

    #[test]
    fn outline_tracks_the_active_document_and_jumps_to_heading_targets() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "outline.md",
            "# 标题 🙂\r\n\r\n## 计划\r\n\r\n正文\r\n",
        );
        let id = state.open_markdown("outline.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        // The poll schedules the outline worker; entries render once it
        // publishes on a later frame.
        let ready = wait_for(&mut runtime, |runtime| {
            has_key(runtime, &crate::workspace_search::outline_entry_key(0))
        });
        assert!(ready, "outline entries did not publish");
        assert_eq!(
            element(&runtime, crate::workspace_search::OUTLINE_COUNT_KEY)
                .text
                .as_deref(),
            Some("2")
        );

        runtime.click(&crate::workspace_search::outline_entry_key(1));
        runtime.frame(1.0 / 60.0);
        let (_, pane) = runtime.state.document_and_pane(id).unwrap();
        let selection = pane.selections().primary();
        assert!(selection.is_empty());
        let text = runtime.state.document_text(id).unwrap();
        assert!(
            text.get(selection.head.get()..)
                .is_some_and(|rest| rest.starts_with("计划")),
            "the caret lands at the second heading's title start"
        );
        assert!(element(&runtime, EDITOR_KEY).focused);
    }

    #[test]
    fn escape_closes_workspace_search_and_returns_focus_to_the_editor() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "alpha RUNE\n");
        state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("workspace".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(element(&runtime, crate::workspace_search::SEARCH_FIELD_KEY).focused);

        runtime.key(KeyEvent::from(Key::Escape));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);
        assert!(element(&runtime, EDITOR_KEY).focused);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!has_key(&runtime, crate::workspace_search::SEARCH_KEY));
    }

    #[test]
    fn workspace_search_runs_per_window_over_the_shared_workspace() {
        let (temp, mut state) = workspace();
        write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n");
        write(&temp, "second.md", "second\r\n");
        let first = state.open_markdown("第一篇.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::NEW_WINDOW_KEY);
        runtime.frame(1.0 / 60.0);
        let key = "workspace-1".to_owned();
        runtime.with_window(&key, |window| {
            window.click(crate::window::COMMANDS_KEY);
            window.frame(1.0 / 60.0);
            window.key(Key::Text("workspace".to_owned()).into());
            window.frame(1.0 / 60.0);
            window.key(KeyEvent::from(Key::Enter));
            window.frame(1.0 / 60.0);
            assert!(window.state.view(Some(&key)).unwrap().window.search_open);
            window.key(Key::Text("RUNE".to_owned()).into());
        });
        // Only the secondary window's search panel opened.
        assert!(!runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);

        // The secondary window's worker publishes through its own poll.
        let ready = wait_for_window(&mut runtime, &key, |window, key| {
            window
                .state
                .view(Some(key))
                .unwrap()
                .window
                .search_host
                .search()
                .phase()
                == &crate::workspace_search::SearchPhase::Ready { hits: 1, files: 1 }
        });
        assert!(ready, "the secondary window's search did not publish");
        // The main window's search stayed idle and its tab stayed active.
        assert_eq!(
            runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
                .search_host
                .search()
                .phase(),
            &crate::workspace_search::SearchPhase::Idle
        );
        assert_eq!(runtime.state.active_document(), Some(first));
    }

    /// Opens the settings page through the palette's `Settings` command.
    fn open_settings(runtime: &mut Runtime<WorkbenchState>) {
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("settings".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }

    /// Runs queued handlers, then lets colour and layout springs settle so
    /// assertions see the presented end state instead of a transition frame.
    fn settle(runtime: &mut Runtime<WorkbenchState>) {
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }

    #[test]
    fn palette_settings_opens_the_page_and_escape_closes_it() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "# Note\n\nbody\n");
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        open_settings(&mut runtime);
        // The page replaces the document in the window's content area.
        assert!(
            runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
                .settings_panel
                .is_open()
        );
        assert!(has_key(&runtime, crate::settings::PANEL_KEY));
        assert!(runtime.find(&block_key(id, 0)).is_none());

        // Focus a control inside the page; Escape still arrives through the
        // preview walk and returns focus to the editor.
        runtime.click(crate::settings::THEME_DARK_KEY);
        settle(&mut runtime);
        assert!(element(&runtime, crate::settings::THEME_DARK_KEY).focused);
        runtime.key(KeyEvent::from(Key::Escape));
        runtime.frame(1.0 / 60.0);
        assert!(
            !runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
                .settings_panel
                .is_open()
        );
        assert!(element(&runtime, EDITOR_KEY).focused);
        settle(&mut runtime);
        assert!(!has_key(&runtime, crate::settings::PANEL_KEY));
        // The document came back. Closing the page is not Cancel: the Dark
        // preview stays applied until Cancel or window close releases it.
        assert!(has_key(&runtime, &block_key(id, 0)));
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
    }

    #[test]
    fn settings_preview_repaints_every_surface_and_save_persists() {
        let (temp, root) = {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("workspace");
            fs::create_dir(&root).unwrap();
            (temp, root)
        };
        write(&temp, "note.md", "# Note\n\nbody\n");
        let settings_path = temp.path().join("settings.json");
        let session = crate::settings::session_at(&settings_path);
        let mut state = WorkbenchState::open_with_settings_for_tests(&root, session).unwrap();
        state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        open_settings(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(false).canvas
        );

        // Preview Dark: every surface repaints immediately, nothing persists.
        runtime.click(crate::settings::THEME_DARK_KEY);
        settle(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
        assert_eq!(
            element(&runtime, crate::settings::PANEL_KEY).fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
        assert!(
            !settings_path.exists(),
            "a preview never writes the settings file"
        );

        // Cancel releases the preview and repaints light again.
        runtime.click(crate::settings::CANCEL_KEY);
        settle(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(false).canvas
        );

        // Preview Dark again and Save: the file now holds the choice and the
        // page stays dark from the committed value.
        runtime.click(crate::settings::THEME_DARK_KEY);
        settle(&mut runtime);
        runtime.click(crate::settings::SAVE_KEY);
        settle(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
        let reloaded = crate::settings::session_at(&settings_path);
        let committed = reloaded.borrow().settings().clone();
        assert_eq!(
            committed.appearance.theme,
            pica_settings::ThemeSetting::Dark
        );
    }

    #[test]
    fn settings_preview_is_shared_and_noted_in_the_other_window() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "# Note\n\nbody\n");
        state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        // The main window previews Dark.
        open_settings(&mut runtime);
        runtime.click(crate::settings::THEME_DARK_KEY);
        runtime.frame(1.0 / 60.0);

        // The second window sees the same applied preview and explains its
        // owner instead of offering it as its own draft.
        runtime.click(crate::window::NEW_WINDOW_KEY);
        runtime.frame(1.0 / 60.0);
        let key = "workspace-1".to_owned();
        runtime.with_window(&key, |window| {
            window.click(crate::window::COMMANDS_KEY);
            window.frame(1.0 / 60.0);
            window.key(Key::Text("settings".to_owned()).into());
            window.frame(1.0 / 60.0);
            window.key(KeyEvent::from(Key::Enter));
            window.settle_all();
            window.frame(1.0 / 60.0);
            let panel = window
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(crate::settings::PANEL_KEY))
                .expect("settings page mounted in the second window");
            assert_eq!(panel.fill, crate::theme::WorkbenchTheme::new(true).canvas);
            let note = window
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(crate::settings::PREVIEW_NOTE_KEY))
                .expect("preview note shown while another window owns the preview");
            assert_eq!(
                note.text.as_deref(),
                Some("Another window is previewing unsaved settings. Save here to replace it.")
            );
        });

        // Releasing the owner's preview (the window-drop path uses the same
        // cancel) repaints the second window's page without any save. The
        // state is shared, so this mutates it in place.
        runtime
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("main window state exists")
            .settings_panel
            .reload();
        let mut light = false;
        runtime.with_window(&key, |window| {
            window.frame(1.0 / 60.0);
            window.settle_all();
            window.frame(1.0 / 60.0);
            light = window.elements().into_iter().any(|element| {
                element.key.as_deref() == Some(crate::settings::PANEL_KEY)
                    && element.fill == crate::theme::WorkbenchTheme::new(false).canvas
            });
        });
        assert!(light, "releasing the owner's preview repaints the page");
    }

    #[test]
    fn titlebar_clears_macos_traffic_lights_and_collapses_in_fullscreen() {
        let (_temp, state) = workspace();
        let mut runtime = runtime(state);
        let mut mac_insets = rune::ChromeInsets::default();
        mac_insets.height = crate::window::TITLEBAR_HEIGHT;
        mac_insets.leading = 78.0;
        runtime.set_chrome_insets(mac_insets);
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        let windowed_x = element(&runtime, crate::window::TITLEBAR_SIDEBAR_KEY).rect[0];
        assert!(
            windowed_x >= 78.0,
            "sidebar toggle must clear macOS traffic-light inset (got x={windowed_x})"
        );

        runtime.set_chrome_insets(rune::ChromeInsets::default());
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        let fullscreen_x = element(&runtime, crate::window::TITLEBAR_SIDEBAR_KEY).rect[0];
        assert!(
            fullscreen_x < 24.0,
            "sidebar toggle returns to leading edge when traffic lights hide in fullscreen (got x={fullscreen_x})"
        );
    }

    #[test]
    fn caret_blink_and_movement_never_jitter_text_layout() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "jitter.md",
            "第一段包含中文和 English 混合排版内容，用于验证光标闪烁与移动不会引起文字抖动。\n\n第二段位置必须完全稳定。\n",
        );
        state.open_markdown("jitter.md").unwrap();
        let mut runtime = runtime(state);
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);

        let leaves: Vec<(String, [f32; 4])> = runtime
            .elements()
            .into_iter()
            .filter_map(|el| {
                let key = el.key?;
                key.starts_with("leaf-").then_some((key, el.rect))
            })
            .collect();
        assert!(
            leaves.len() >= 2,
            "expected two paragraph leaves, got {leaves:?}"
        );
        let (first_leaf_key, first_rect_on) = leaves[0].clone();
        let (second_leaf_key, second_rect_on) = leaves[1].clone();
        let caret_on = element(&runtime, EDITOR_CARET);
        assert_eq!(caret_on.rect[2], 2.0, "caret bar keeps 2 pt width");
        assert!(caret_on.rect[3] >= 16.0, "caret bar has visible height");
        assert_ne!(
            caret_on.fill,
            Color::TRANSPARENT,
            "caret visible on blink-on"
        );

        // Toggle blink off: leaf geometry, sibling y-position, and caret box must stay identical.
        runtime
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .caret_blink_visible = false;
        runtime.invalidate();
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            element(&runtime, &first_leaf_key).rect,
            first_rect_on,
            "blinking caret off must not shift first leaf bounds"
        );
        assert_eq!(
            element(&runtime, &second_leaf_key).rect,
            second_rect_on,
            "blinking caret off must not shift following paragraph"
        );
        let caret_off = element(&runtime, EDITOR_CARET);
        assert_eq!(
            caret_off.rect, caret_on.rect,
            "caret geometry remains anchored during blink-off"
        );
        if !rune::is_headless() {
            assert_eq!(
                caret_off.fill,
                Color::TRANSPARENT,
                "blink-off hides caret via transparent fill rather than unmounting"
            );
        }

        // Move caret into the middle of the paragraph and also test unfocused (no caret):
        // line height and sibling paragraph position must remain bit-for-bit identical.
        let main = runtime
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap();
        main.caret_blink_visible = true;
        runtime.click(EDITOR_KEY);
        runtime.key(KeyEvent::from(Key::Right));
        runtime.key(KeyEvent::from(Key::Right));
        runtime.key(KeyEvent::from(Key::Right));
        runtime.frame(1.0 / 60.0);
        let caret_moved = element(&runtime, EDITOR_CARET);
        assert!(
            caret_moved.rect[0] > caret_on.rect[0],
            "caret advances horizontally across glyphs"
        );
        assert_eq!(
            element(&runtime, &first_leaf_key).rect,
            first_rect_on,
            "moving caret inside paragraph must not alter paragraph height or width"
        );
        assert_eq!(
            element(&runtime, &second_leaf_key).rect,
            second_rect_on,
            "moving caret inside paragraph must not shift following paragraph"
        );

        // Unfocus editor (removes caret inline slot completely): paragraph height & sibling y
        // still stay identical because zero-width TextCenter slot never inflated line metrics.
        runtime
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .editor_focused = false;
        runtime.invalidate();
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.find(EDITOR_CARET).is_none(),
            "unfocused editor omits caret"
        );
        assert_eq!(
            element(&runtime, &first_leaf_key).rect,
            first_rect_on,
            "unfocusing editor must not change paragraph height"
        );
        assert_eq!(
            element(&runtime, &second_leaf_key).rect,
            second_rect_on,
            "unfocusing editor must not shift following paragraph"
        );
    }

    #[test]
    fn open_folder_command_requests_folder_dialog_and_switches_workspace() {
        let (_temp_a, state) = workspace();
        let temp_b = tempfile::tempdir().unwrap();
        let root_b = temp_b.path().join("other_workspace");
        std::fs::create_dir(&root_b).unwrap();
        std::fs::write(root_b.join("picked.md"), "# Picked\n").unwrap();

        let mut runtime = runtime(state);
        runtime.update(|s, tx| {
            crate::workbench_host::dispatch_command_effect(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::commands::CommandEffect::OpenFolder,
                tx,
            );
        });
        runtime.frame(1.0 / 60.0);
        let dialog = runtime
            .file_dialog()
            .expect("OpenFolder must queue a native folder picker dialog");
        assert_eq!(dialog.0, rune::FileDialogKind::Folder);

        runtime
            .resolve_file_dialog(Some(root_b.clone()))
            .expect("resolve folder picker");
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);

        let canonical_b = std::fs::canonicalize(&root_b).unwrap();
        assert_eq!(
            runtime.state.workspace.root(),
            canonical_b.as_path(),
            "resolving OpenFolder must switch workspace to the picked directory"
        );
        let has_picked = runtime
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .files_panel
            .rows()
            .iter()
            .any(|row| row.entry.path.as_str() == "picked.md");
        assert!(
            has_picked,
            "Files panel refreshes to show picked folder entries"
        );
    }

    #[test]
    fn caret_blink_uses_live_fill_without_dirtying_poll_and_keys_inline_slot() {
        let (temp, mut state) = workspace();
        write(&temp, "blink.md", "正文包含公式 $x + y$ 和中文。\n");
        state.open_markdown("blink.md").unwrap();
        let mut rt = Runtime::new(state, view, (900.0, 650.0), Env::new(true, 1.0));
        rt.poll = Some(crate::state::poll);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);

        // Keyed caret wrapper prevents unkeyed sibling shifts alongside inline math widgets.
        assert!(
            has_key(&rt, "editor-caret-slot"),
            "caret inline wrapper must carry a stable key"
        );
        assert!(has_key(&rt, EDITOR_CARET), "caret bar must be mounted");

        // Advance past multiple blink periods: caret_fill toggles via Live<Color>,
        // while poll returns false (zero idle view rebuilds).
        for _ in 0..40 {
            rt.frame(0.56);
        }
        let main = rt.state.windows.get(crate::state::MAIN_WINDOW_KEY).unwrap();
        assert!(main.caret_onscreen.get());

        // After 60s idle, caret returns to solid accent fill.
        rt.frame(45.0);
        let main = rt.state.windows.get(crate::state::MAIN_WINDOW_KEY).unwrap();
        assert!(
            main.caret_blink_visible,
            "caret stops blinking and stays solid after 60s idle"
        );
        assert_ne!(
            main.caret_fill.get(),
            Color::TRANSPARENT,
            "solid idle caret keeps visible accent fill"
        );
    }

    #[test]
    fn virtualized_large_doc_uses_scrollbar_keys_sidebar_and_keeps_wide_tables_non_overlapping() {
        let (temp, mut state) = workspace();
        let mut md = String::from(
            "# ABI Reference\n\n| A | B | C | D | E | F |\n| --- | --- | --- | --- | --- | --- |\n| `0x00007fffffffe000` | `%rdi` | `%rsi` | `%rdx` | `%rcx` | Long ABI register description |\n\n",
        );
        for i in 0..80 {
            md.push_str(&format!(
                "## Section {i}\n\nParagraph {i} with inline code `%rsp` and math $x_{i} + 1$.\n\n"
            ));
        }
        write(&temp, "large-abi.md", &md);
        state.open_markdown("large-abi.md").unwrap();
        let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);

        // Unified viewport + scrollbar + location-bar title/projection + virtual rows.
        assert!(has_key(&rt, "document-scroll"));
        assert!(has_key(&rt, "document-scrollbar"));
        assert!(has_key(&rt, "document-title"));
        assert!(has_key(&rt, "projection-control"));
        assert!(has_key(&rt, "document-virtual-blocks"));
        assert!(has_key(&rt, "workspace-main"));
        assert!(has_key(&rt, "navigation-column"));

        // Toggling sidebar collapse swaps cleanly to keyed placeholder without sibling shifts.
        rt.click("activity-files");
        rt.frame(1.0 / 60.0);
        assert!(has_key(&rt, "navigation-column-collapsed"));
        assert!(has_key(&rt, "workspace-main"));

        // Switch to Live preview via the location-bar control so the 2D table island mounts.
        rt.click("projection-live");
        rt.frame(1.0 / 60.0);

        // Verify adjacent cells in row 1 do not horizontally overlap each other.
        let c0 = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("-r1-c0")))
            .expect("row 1 col 0");
        let c1 = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("-r1-c1")))
            .expect("row 1 col 1");
        assert!(
            c0.rect[0] + c0.rect[2] <= c1.rect[0] + 0.5,
            "table columns must not overlap: c0={:?}, c1={:?}",
            c0.rect,
            c1.rect
        );
    }

    #[test]
    fn tabs_never_overlap_and_left_close_buttons_align_for_rapid_closing() {
        let (temp, mut state) = workspace();
        let names = [
            "01-系统引导与内核启动流程详解.md",
            "02-x86-64 汇编、过程与 ABI.md",
            "03-虚拟内存页表与 TLB 缓存分析.md",
            "04-concurrency-and-lock-free-rings.md",
        ];
        let mut ids = Vec::new();
        for name in names {
            write(&temp, name, &format!("# {name}\n"));
            ids.push(state.open_markdown(name).unwrap());
        }
        let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);

        // Verify adjacent tabs never horizontally overlap and every close button sits
        // to the LEFT of its tab title button.
        let mut rects = Vec::new();
        for &id in &ids {
            let item = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(tab_item_key(id).as_str()))
                .expect("tab item mounted");
            let close = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(close_key(id).as_str()))
                .expect("tab close button mounted");
            let tab = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(tab_key(id).as_str()))
                .expect("tab title button mounted");
            assert!(
                close.rect[0] + close.rect[2] <= tab.rect[0] + 0.5,
                "close button must sit cleanly to the left of tab title: close={:?}, tab={:?}",
                close.rect,
                tab.rect
            );
            rects.push(item.rect);
        }
        for pair in rects.windows(2) {
            assert!(
                pair[0][0] + pair[0][2] <= pair[1][0] + 0.5,
                "adjacent tabs must never overlap: left={:?}, right={:?}",
                pair[0],
                pair[1]
            );
        }

        // Rapid-click close test: clicking close on tab 0 moves tab 1's close button
        // to the exact same screen coordinate so the user can click repeatedly in place.
        let first_close = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(close_key(ids[0]).as_str()))
            .expect("first close");
        let cx = first_close.rect[0] + first_close.rect[2] * 0.5;
        let cy = first_close.rect[1] + first_close.rect[3] * 0.5;
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);

        let next_close = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(close_key(ids[1]).as_str()))
            .expect("second tab shifted into first slot");
        assert!(
            (next_close.rect[0] - first_close.rect[0]).abs() <= 0.5
                && (next_close.rect[1] - first_close.rect[1]).abs() <= 0.5,
            "next tab close button must land directly under the cursor: first={:?}, next={:?}",
            first_close.rect,
            next_close.rect
        );
    }

    #[test]
    fn sidebar_and_outline_drag_handles_track_cursor_linearly_via_live_width() {
        let (temp, mut state) = workspace();
        write(&temp, "doc.md", "# Heading\n\nParagraph text.\n");
        state.open_markdown("doc.md").unwrap();
        let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.check_live_only(false);
        rt.frame(0.0);
        // Let the initial 1200 -> 1280 viewport layout pass settle before measuring drag commits.
        rt.frame(1.0 / 60.0);

        let initial_sidebar = rt
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .sidebar_width;
        let handle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("sidebar-resize-handle"))
            .expect("sidebar resize handle");
        let hx = handle.rect[0] + handle.rect[2] * 0.5;
        let hy = handle.rect[1] + handle.rect[3] * 0.5;

        let commits_before_drag = rt.stats.commits;
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        for step in 1..=5 {
            rt.pointer_move(hx + step as f32 * 8.0, hy);
            rt.frame(1.0 / 60.0);
        }
        let commits_during_drag = rt.stats.commits;
        assert_eq!(
            commits_during_drag, commits_before_drag,
            "live_width drag moves must incur zero full view() commits"
        );
        let live_after_moves = rt
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .sidebar_width_live
            .get();
        assert!(
            (live_after_moves - (initial_sidebar + 40.0)).abs() <= 1.0,
            "sidebar live width must track total drag linearly (+40pt), not quadratically: init={initial_sidebar}, got={live_after_moves}"
        );
        rt.pointer_up(hx + 40.0, hy);
        rt.frame(1.0 / 60.0);
        let committed = rt
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .sidebar_width;
        assert!(
            (committed - (initial_sidebar + 40.0)).abs() <= 1.0,
            "committed sidebar width must match final drag (+40pt): init={initial_sidebar}, got={committed}"
        );

        // Now verify right Outline inspector drag tracks `-drag.dx` linearly with zero mid-drag commits.
        let initial_outline = rt
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .outline_inspector_width;
        let out_handle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("outline-resize-handle"))
            .expect("outline resize handle");
        let ox = out_handle.rect[0] + out_handle.rect[2] * 0.5;
        let oy = out_handle.rect[1] + out_handle.rect[3] * 0.5;

        let commits_before_out = rt.stats.commits;
        rt.pointer_down(ox, oy);
        rt.frame(1.0 / 60.0);
        for step in 1..=5 {
            rt.pointer_move(ox - step as f32 * 6.0, oy);
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            rt.stats.commits, commits_before_out,
            "outline inspector live_width drag moves must incur zero full view() commits"
        );
        rt.pointer_up(ox - 30.0, oy);
        rt.frame(1.0 / 60.0);
        let committed_out = rt
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .outline_inspector_width;
        assert!(
            (committed_out - (initial_outline + 30.0)).abs() <= 1.0,
            "committed outline width must increase linearly by +30pt when dragged left: init={initial_outline}, got={committed_out}"
        );
    }
}
