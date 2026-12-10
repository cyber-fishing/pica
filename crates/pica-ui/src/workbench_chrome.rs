//! Full-parity workbench chrome: cross-platform in-window menubar, Activity Bar,
//! collapsible Sidebar (Files / Outline / Search / Backup & Sync / Publish), all 7 main
//! surfaces, Status Bar (with Task Center + Notification Center), and unified
//! root overlay mounting for `rune_kit::root`.

use std::rc::Rc;

use pica_buffer::TextSource as _;
use pica_settings::PluginSettings;
use pica_workbench::actions::ActionTarget;
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::DocumentId;
use rune::{
    Color, Cursor, Cx, Edge, El, Icon, Spring, SpringPair, TextStyle, Transition, Tx, col, el,
    icon, row, spacer, text,
};
use rune_kit::{Button, ButtonVariant, Dialog, glyphs};

use crate::document_location::{DocumentSaveState, LocationBarMode, LocationBarProps};
use crate::export_panel::ExportPanelActions;
use crate::files_panel::FilesViewConfig;
use crate::i18n::tr;
#[cfg(not(target_os = "macos"))]
use crate::menus::{MenuSnapshot, menubar_view};
use crate::site_export::SiteExportActions;
use crate::site_visibility::SiteVisibilityActions;
use crate::state::{WindowView, WorkbenchRead, WorkbenchState};
use crate::status_chrome::{
    ActiveTargetStatus, PdfStatusInfo, PdfZoomDisplay, StatusBarProps, status_bar_view,
};
use crate::theme::{WorkbenchTheme, focus_color};
#[cfg(not(target_os = "macos"))]
use crate::workbench_host::dispatch_menu_command;
use crate::workbench_host::{
    ActiveSurface, DocFlashKind, SidebarTab, dismiss_doc_flash, dispatch_comparison_resolution,
    dispatch_feishu_action, dispatch_files_action, dispatch_folder_action,
    dispatch_location_action, dispatch_pdf_action, dispatch_problems_command,
    dispatch_quick_open_action, dispatch_resource_action, dispatch_result_action,
    dispatch_review_command, dispatch_status_action, format_active_document_with_feedback,
    select_sidebar_tab,
};

pub(crate) const ACTIVITY_FILES_KEY: &str = "activity-files";
pub(crate) const ACTIVITY_SEARCH_KEY: &str = "activity-search";
pub(crate) const ACTIVITY_PUBLISH_KEY: &str = "activity-publish";
pub(crate) const ACTIVITY_SETTINGS_KEY: &str = "activity-settings";

static ICON_FILES: Icon = Icon {
    name: "pica-act-files",
    view: 16.0,
    body: r#"<path d="M2.5 3.5H6.5L8 5H13.5V12.5H2.5V3.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};
static ICON_SEARCH: Icon = Icon {
    name: "pica-act-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.2" stroke="currentColor"/><path d="M10.2 10.2L13.5 13.5" stroke="currentColor" stroke-linecap="round"/>"#,
};
static ICON_PUBLISH: Icon = Icon {
    name: "pica-act-publish",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor"/><path d="M2.5 8H13.5M8 2.5C9.7 4.2 9.7 11.8 8 13.5M8 2.5C6.3 4.2 6.3 11.8 8 13.5" stroke="currentColor"/>"#,
};
pub(crate) static ICON_SETTINGS: Icon = Icon {
    name: "pica-act-settings",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.1" stroke="currentColor"/><path d="M6.8 2.2H9.2L9.6 3.7C10.1 3.9 10.6 4.2 11.0 4.5L12.5 4.0L13.7 6.1L12.5 7.1C12.6 7.4 12.6 7.7 12.6 8.0C12.6 8.3 12.6 8.6 12.5 8.9L13.7 9.9L12.5 12.0L11.0 11.5C10.6 11.8 10.1 12.1 9.6 12.3L9.2 13.8H6.8L6.4 12.3C5.9 12.1 5.4 11.8 5.0 11.5L3.5 12.0L2.3 9.9L3.5 8.9C3.4 8.6 3.4 8.3 3.4 8.0C3.4 7.7 3.4 7.4 3.5 7.1L2.3 6.1L3.5 4.0L5.0 4.5C5.4 4.2 5.9 3.9 6.4 3.7L6.8 2.2Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};

/// Builds the cross-platform in-window [`rune_kit::Menubar`] (mounted on non-macOS
/// platforms; macOS uses native `App::menu_item` via `window::app`).
pub(crate) fn menubar_section(
    state: &WorkbenchState,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    #[cfg(target_os = "macos")]
    {
        let _ = (state, window_key, theme, overlays);
        el()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Some(window) = state.windows.get(window_key) else {
            return el();
        };
        let applied = window.settings_panel.applied_settings();
        let active_doc = window.pane.tabs().active();
        let (can_undo, can_redo) = active_doc
            .and_then(|id| state.workspace.document(id))
            .map_or((false, false), |doc| (doc.can_undo(), doc.can_redo()));
        let target = active_action_target(state, window_key);
        let snapshot = MenuSnapshot {
            open_menu: window.sub.open_menu.clone(),
            plugins: applied.plugins.clone(),
            target,
            recents: window.sub.session_persistence.app_state.recents().to_vec(),
            can_undo,
            can_redo,
            can_go_back: window.sub.dock.history.has_previous(),
            can_go_forward: window.sub.dock.history.has_next(),
            has_closed_tab: !window.sub.dock.closed.is_empty(),
            can_split: window.sub.dock.can_split(),
            can_close_pane: window.sub.dock.pane_count() > 1,
            sidebar_visible: !window.sub.sidebar_collapsed,
        };
        let keybindings = window.settings_panel.keybindings();
        let kit = theme.kit();
        let key_open = window_key.to_owned();
        let key_cmd = window_key.to_owned();
        row()
            .key("workbench-menubar-bar")
            .w_full()
            .px(8.0)
            .fill(theme.canvas)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
            .child(menubar_view::<WorkbenchState>(
                &snapshot,
                &keybindings,
                &kit,
                overlays,
                move |s, open| {
                    if let Some(w) = s.windows.get_mut(&key_open) {
                        w.sub.open_menu = open;
                    }
                },
                move |s, cmd, tx| dispatch_menu_command(s, &key_cmd, cmd, tx),
            ))
    }
}

/// Computes the current [`ActionTarget`] for menu & command palette gating.
pub(crate) fn active_action_target(state: &WorkbenchState, window_key: &str) -> ActionTarget {
    let Some(window) = state.windows.get(window_key) else {
        return ActionTarget::NoDocument;
    };
    if window.settings_panel.is_open() {
        return ActionTarget::Settings;
    }
    match &window.sub.active_surface {
        ActiveSurface::Pdf(_) => ActionTarget::Pdf,
        ActiveSurface::Resource(path) => ActionTarget::Resource(path.clone()),
        ActiveSurface::Document => window
            .pane
            .tabs()
            .active()
            .and_then(|document| {
                let path = state.workspace.document_path(document)?;
                let revision = state.workspace.document(document)?.revision();
                if path.is_markdown() {
                    Some(ActionTarget::OpenMarkdown { document, revision })
                } else {
                    Some(ActionTarget::SourceText { document, revision })
                }
            })
            .unwrap_or(ActionTarget::NoDocument),
        _ => ActionTarget::NoDocument,
    }
}

/// Renders the left vertical Activity Bar strictly for workspace-level navigation
/// (Files, Search, Git, Publish) plus account & settings at the bottom.
///
/// Outline lives uniquely in the right inspector rail (with its titlebar toggle),
/// and Problems / Agent Review live uniquely in the bottom status bar so no control
/// or status counter is duplicated across the workbench.
pub(crate) fn activity_bar_view(
    state: &WorkbenchState,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let Some(window) = state.windows.get(window_key) else {
        return el();
    };
    let plugins = window.settings_panel.applied_settings().plugins;
    let collapsed = window.sub.sidebar_collapsed && !window.search_open;
    let active_tab = window.sub.sidebar_tab;
    let settings_open = window.settings_panel.is_open();
    let has_publish = plugins.enabled(plugin_ids::SITE_PUBLISHING);

    let mut top = col().w_full().items_center().gap(4.0).pt(6.0);

    top = top.child(activity_btn(
        ACTIVITY_FILES_KEY,
        &ICON_FILES,
        tr("panels.files"),
        !collapsed && active_tab == SidebarTab::Files,
        theme,
        window_key,
        |s, key, tx| toggle_or_select_sidebar(s, &key, SidebarTab::Files, tx),
    ));
    top = top.child(activity_btn(
        ACTIVITY_SEARCH_KEY,
        &ICON_SEARCH,
        tr("panels.search"),
        !collapsed && (active_tab == SidebarTab::Search || window.search_open),
        theme,
        window_key,
        |s, key, tx| toggle_or_select_sidebar(s, &key, SidebarTab::Search, tx),
    ));

    if has_publish {
        top = top.child(el().w(16.0).h(1.0).my(4.0).fill(theme.rule.alpha(0.6)));
        top = top.child(activity_btn(
            ACTIVITY_PUBLISH_KEY,
            &ICON_PUBLISH,
            tr("publish_center.panel"),
            !collapsed && active_tab == SidebarTab::Publish,
            theme,
            window_key,
            |s, key, tx| toggle_or_select_sidebar(s, &key, SidebarTab::Publish, tx),
        ));
    }

    let mut bottom = col().w_full().items_center().gap(6.0).pb(8.0);
    if plugins.enabled(plugin_ids::GITHUB) {
        bottom = bottom.child(state.app.github.activity_button_view(
            theme,
            overlays,
            |s: &mut WorkbenchState| &mut s.app.github,
        ));
    }
    bottom = bottom.child(activity_btn(
        ACTIVITY_SETTINGS_KEY,
        &ICON_SETTINGS,
        tr("settings.title"),
        settings_open,
        theme,
        window_key,
        |s, key, tx| {
            let currently_open = s
                .windows
                .get(&key)
                .is_some_and(|w| w.settings_panel.is_open());
            if currently_open {
                if let Some(w) = s.windows.get_mut(&key) {
                    w.settings_panel.set_open(false);
                    w.sub.active_surface = ActiveSurface::Document;
                }
            } else {
                crate::workbench_host::dispatch_command_effect(
                    s,
                    &key,
                    crate::commands::CommandEffect::Settings,
                    tx,
                );
            }
        },
    ));

    col()
        .key("activity-bar")
        .role("toolbar")
        .label("Workbench navigation")
        .w(42.0)
        .h_full()
        .fill(theme.canvas)
        .border_sides(
            [0.0, if collapsed { 0.0 } else { 1.0 }, 0.0, 0.0],
            theme.rule.alpha(0.55),
        )
        .child(top)
        .child(spacer())
        .child(bottom)
}

fn toggle_or_select_sidebar(
    state: &mut WorkbenchState,
    window_key: &str,
    tab: SidebarTab,
    tx: &mut Tx,
) {
    let should_collapse = state
        .windows
        .get(window_key)
        .is_some_and(|w| !w.sub.sidebar_collapsed && w.sub.sidebar_tab == tab);
    if should_collapse {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.sidebar_collapsed = true;
            if tab == SidebarTab::Search {
                w.search_open = false;
            }
            w.settings_panel
                .persist_layout(w.sub.sidebar_width, w.sub.sidebar_collapsed);
            w.sub.sync_visibility(&mut state.workspace);
        }
    } else {
        select_sidebar_tab(state, window_key, tab, tx);
    }
}

#[allow(clippy::too_many_arguments)]
fn activity_btn(
    key: &'static str,
    glyph: &'static Icon,
    label: String,
    active: bool,
    theme: WorkbenchTheme,
    window_key: &str,
    on_press: impl Fn(&mut WorkbenchState, String, &mut Tx) + 'static,
) -> El {
    let wkey = window_key.to_owned();
    let btn = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .checked(active)
        .focusable(true)
        .size(32.0, 32.0)
        .center()
        .radius(6.0)
        .cursor(rune::Cursor::Pointer)
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |s: &mut WorkbenchState, tx| on_press(s, wkey.clone(), tx))
        .child(icon(glyph, 16.0).color(if active {
            theme.ink
        } else {
            theme.muted.alpha(0.85)
        }));
    row()
        .w_full()
        .h(34.0)
        .items_center()
        .child(
            el().w(2.0)
                .h(if active { 14.0 } else { 0.0 })
                .radius(1.0)
                .fill(if active {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                }),
        )
        .child(row().grow(1.0).center().child(btn))
        .child(el().w(2.0))
}

/// Renders the collapsible left Sidebar hosting the active [`SidebarTab`].
pub(crate) fn sidebar_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    if window.sub.sidebar_collapsed && !window.search_open {
        return el().key("navigation-column-collapsed");
    }
    let applied = window.settings_panel.applied_settings();
    let width = window.sub.sidebar_width.clamp(
        pica_settings::SIDEBAR_WIDTH_MIN,
        pica_settings::SIDEBAR_WIDTH_MAX,
    );

    let effective_tab = if window.search_open {
        SidebarTab::Search
    } else {
        window.sub.sidebar_tab
    };

    let body = match effective_tab {
        SidebarTab::Files => {
            let pinned_notes = window
                .sub
                .session_persistence
                .pinned_notes(state.workspace.root())
                .to_vec();
            let recent_notes: Vec<(String, String)> = window
                .sub
                .empty_stage_recent_notes
                .iter()
                .map(|n| (n.rel_path.clone(), n.title.clone()))
                .collect();
            let files_cfg = FilesViewConfig {
                theme,
                plugins: applied.plugins.clone(),
                open_gesture: applied.files.open_gesture,
                pinned_notes,
                recent_notes,
            };
            let k_read = window_key.to_owned();
            let k_edit = window_key.to_owned();
            let k_act = window_key.to_owned();
            let files_el = crate::files_panel::view::<WorkbenchState>(
                &window.sub.files_panel,
                files_cfg,
                overlays,
                move |s| s.windows.get(&k_read).map(|w| &w.sub.files_panel),
                move |s| {
                    let panel = &mut s
                        .windows
                        .get_mut(&k_edit)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .files_panel;
                    (panel, &mut s.workspace)
                },
                move |s, action, tx| dispatch_files_action(s, &k_act, action, tx),
            );
            // Dedicated full-height Files panel — Outline lives cleanly in its own
            // resizable right-side Inspector rail (or the Outline sidebar tab).
            col()
                .key("navigation-section")
                .w_full()
                .h_full()
                .min_h(0.0)
                .child(files_el)
        }
        SidebarTab::Outline => crate::view::outline_section(state, window_view, cx, window_key),
        SidebarTab::Search => crate::view::search_section(window_view, cx, window_key),
        SidebarTab::Publish => {
            let k_pub = window_key.to_owned();
            window
                .sub
                .publish_sidebar
                .view::<WorkbenchState, _>(theme, overlays, move |s| {
                    &mut s
                        .windows
                        .get_mut(&k_pub)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .publish_sidebar
                })
        }
    };

    let k_resize = window_key.to_owned();
    let resize_handle = row()
        .key("sidebar-resize-handle")
        .role("separator")
        .label("Resize sidebar")
        .w(6.0)
        .shrink_by(0.0)
        .h_full()
        .justify_center()
        .cursor(rune::Cursor::ResizeEw)
        .hover(theme.accent.alpha(0.32))
        .on_drag(move |s: &mut WorkbenchState, drag, tx| {
            if let Some(w) = s.windows.get_mut(&k_resize) {
                match drag.phase {
                    rune::Phase::Down if drag.clicks >= 2 => {
                        let reset = pica_settings::SIDEBAR_WIDTH_DEFAULT;
                        w.sub.sidebar_width = reset;
                        w.sidebar_width_live.set(reset);
                        w.settings_panel
                            .persist_layout(reset, w.sub.sidebar_collapsed);
                        tx.instant();
                    }
                    rune::Phase::Down => {
                        // `drag.dx` is total travel since press; capture the starting width once.
                        drag.data = w.sub.sidebar_width.clamp(
                            pica_settings::SIDEBAR_WIDTH_MIN,
                            pica_settings::SIDEBAR_WIDTH_MAX,
                        );
                        tx.live_only();
                    }
                    rune::Phase::Move => {
                        // Patch only Taffy width via `Live<f32>` + `live_only` — zero `view()`
                        // rebuilds while dragging for crisp 120fps responsiveness.
                        let next = (drag.data + drag.dx).round().clamp(
                            pica_settings::SIDEBAR_WIDTH_MIN,
                            pica_settings::SIDEBAR_WIDTH_MAX,
                        );
                        if (w.sidebar_width_live.get() - next).abs() > 0.01 {
                            w.sidebar_width_live.set(next);
                        }
                        tx.live_only();
                    }
                    rune::Phase::Up => {
                        let final_w = if drag.cancelled() {
                            drag.data
                        } else {
                            (drag.data + drag.dx).round().clamp(
                                pica_settings::SIDEBAR_WIDTH_MIN,
                                pica_settings::SIDEBAR_WIDTH_MAX,
                            )
                        };
                        w.sub.sidebar_width = final_w;
                        w.sidebar_width_live.set(final_w);
                        w.settings_panel
                            .persist_layout(final_w, w.sub.sidebar_collapsed);
                        tx.instant();
                    }
                }
            }
        });

    row()
        .key("navigation-column")
        .w(width)
        .live_width(&window.sidebar_width_live)
        .shrink_by(0.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .clip_rounded(0.0)
        .motion(rune::Spring::NONE)
        .fill(theme.canvas)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .clip_rounded(0.0)
                .child(body),
        )
        .child(resize_handle)
}

/// Minimum window width at which the right-side Outline inspector rail stays visible.
pub(crate) const OUTLINE_INSPECTOR_MIN_VIEWPORT: f32 = 840.0;
const OUTLINE_INSPECTOR_MIN_W: f32 = 176.0;
const OUTLINE_INSPECTOR_MAX_W: f32 = 380.0;
const OUTLINE_INSPECTOR_DEFAULT_W: f32 = 224.0;

/// Whether the right-side resizable Outline inspector rail is currently visible.
///
/// Automatically yields when the left sidebar is already displaying Outline
/// (preventing duplicate keys/content), on narrow viewports, or in multi-pane split mode.
#[must_use]
pub(crate) fn outline_inspector_visible(window: &crate::state::WindowState) -> bool {
    let left_shows_outline = !window.sub.sidebar_collapsed
        && !window.search_open
        && window.sub.sidebar_tab == SidebarTab::Outline;
    window.outline_inspector_open
        && !left_shows_outline
        && window.sub.viewport_width >= OUTLINE_INSPECTOR_MIN_VIEWPORT
        && window.sub.dock.pane_count() == 1
        && !window.settings_panel.is_open()
        && matches!(effective_surface(window), ActiveSurface::Document)
        && window.pane.tabs().active().is_some()
}

/// Renders the collapsible, drag-resizable right-side Outline inspector rail
/// (OpenCode Rune `SplitView` inspector ergonomics).
pub(crate) fn outline_inspector_view(
    host: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    if !outline_inspector_visible(window) {
        return el().key("outline-inspector-collapsed");
    }
    let width = window
        .outline_inspector_width
        .clamp(OUTLINE_INSPECTOR_MIN_W, OUTLINE_INSPECTOR_MAX_W);
    let k_resize = window_key.to_owned();
    let resize_handle = row()
        .key("outline-resize-handle")
        .role("separator")
        .label("Resize outline panel")
        .w(6.0)
        .shrink_by(0.0)
        .h_full()
        .justify_center()
        .cursor(rune::Cursor::ResizeEw)
        .hover(theme.accent.alpha(0.32))
        .on_drag(move |s: &mut WorkbenchState, drag, tx| {
            if let Some(w) = s.windows.get_mut(&k_resize) {
                match drag.phase {
                    rune::Phase::Down if drag.clicks >= 2 => {
                        w.outline_inspector_width = OUTLINE_INSPECTOR_DEFAULT_W;
                        w.outline_width_live.set(OUTLINE_INSPECTOR_DEFAULT_W);
                        tx.instant();
                    }
                    rune::Phase::Down => {
                        drag.data = w
                            .outline_inspector_width
                            .clamp(OUTLINE_INSPECTOR_MIN_W, OUTLINE_INSPECTOR_MAX_W);
                        tx.live_only();
                    }
                    rune::Phase::Move => {
                        let next = (drag.data - drag.dx)
                            .round()
                            .clamp(OUTLINE_INSPECTOR_MIN_W, OUTLINE_INSPECTOR_MAX_W);
                        if (w.outline_width_live.get() - next).abs() > 0.01 {
                            w.outline_width_live.set(next);
                        }
                        tx.live_only();
                    }
                    rune::Phase::Up => {
                        let final_w = if drag.cancelled() {
                            drag.data
                        } else {
                            (drag.data - drag.dx)
                                .round()
                                .clamp(OUTLINE_INSPECTOR_MIN_W, OUTLINE_INSPECTOR_MAX_W)
                        };
                        w.outline_inspector_width = final_w;
                        w.outline_width_live.set(final_w);
                        tx.instant();
                    }
                }
            }
        });
    row()
        .key("outline-inspector")
        .w(width)
        .live_width(&window.outline_width_live)
        .shrink_by(0.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .clip_rounded(0.0)
        .motion(rune::Spring::NONE)
        .fill(theme.canvas)
        .child(resize_handle)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .clip_rounded(0.0)
                .child(crate::view::outline_section(
                    host,
                    window_view,
                    cx,
                    window_key,
                )),
        )
}

/// Renders the active main-pane surface — using `rune_kit::Dock` when multiple
/// split panes are open, or a direct surface when single-pane.
pub(crate) fn main_surface_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    if window.settings_panel.is_open() {
        let backup_card = build_backup_settings_card(window_view, window_key, theme);
        return crate::settings_host::panel_view_with_backup(
            window_view,
            cx,
            window_key,
            backup_card,
        );
    }

    if window.sub.dock.pane_count() > 1 {
        let kit = theme.kit();
        let pane_slots = window.sub.dock.pane_order();
        let mut rendered: std::collections::BTreeMap<crate::dock::PaneSlotId, El> =
            std::collections::BTreeMap::new();
        for slot in pane_slots {
            let pane_el =
                render_dock_pane(state, window_view, cx, window_key, slot, theme, overlays);
            rendered.insert(slot, pane_el);
        }
        let cells = std::cell::RefCell::new(rendered);
        let k_ratio = window_key.to_owned();
        return rune_kit::Dock::new(&window.sub.dock.layout, move |slot| {
            cells
                .borrow_mut()
                .remove(slot)
                .unwrap_or_else(|| crate::view::empty_state(theme))
        })
        .key(format!("workbench-dock-{window_key}"))
        .pane_key(|slot| slot.key())
        .min_pane_size(240.0)
        .divider_width(1.0)
        .divider_color(theme.rule)
        .active_divider_color(theme.accent)
        .on_ratio_change(move |s: &mut WorkbenchState, path, ratio| {
            if let Some(w) = s.windows.get_mut(&k_ratio) {
                w.sub.dock.set_split_ratio(&path, ratio);
            }
        })
        .build(&kit);
    }

    render_surface(
        state,
        window_view,
        cx,
        window_key,
        &effective_surface(window),
        window_view.active_document(),
        None,
        theme,
        overlays,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_dock_pane(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let is_focused = window.sub.dock.active_pane == slot;
    let pane = window.sub.dock.panes.get(&slot);
    let active_tab = pane.and_then(crate::dock::DockPane::active_tab).cloned();

    let mut header_tabs = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .items_center()
        .scroll_x();
    if let Some(p) = pane {
        for (_handle, tab) in p.ordered_tabs() {
            let is_tab_active = active_tab.as_ref() == Some(tab);
            let tc = theme.tab_chrome(is_tab_active);
            let is_preview = p.is_preview(tab);
            let dirty = matches!(tab, crate::dock::PaneTab::Document(id) if window_view.document_is_dirty(*id).unwrap_or(false));
            let title = pane_tab_title(window_view, tab);
            let title_font = theme.tab_label_font(is_tab_active, is_preview);
            let tab_click = tab.clone();
            let tab_close = tab.clone();
            let tab_ctx = tab.clone();
            let tab_drag = tab.clone();
            let tab_drop = tab.clone();
            let k_act = window_key.to_owned();
            let k_cls = window_key.to_owned();
            let k_ctx = window_key.to_owned();
            let k_drag = window_key.to_owned();
            let mut label_row = row()
                .role("tab")
                .checked(is_tab_active)
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .items_center()
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    // If a tab drag is in progress, clicking/dropping onto this tab reorders it!
                    let dragged = s
                        .windows
                        .get_mut(&k_act)
                        .and_then(|w| w.sub.dragging_tab.take());
                    if let Some((from_slot, dragged_tab)) = dragged {
                        if from_slot == slot && dragged_tab != tab_drop {
                            crate::workbench_host::reorder_tab_before(
                                s,
                                &k_act,
                                slot,
                                &dragged_tab,
                                Some(&tab_drop),
                            );
                        } else if from_slot != slot {
                            crate::workbench_host::move_or_split_tab(
                                s,
                                &k_act,
                                from_slot,
                                dragged_tab,
                                slot,
                                None,
                                tx,
                            );
                        }
                        return;
                    }
                    if is_tab_active && is_preview {
                        crate::workbench_host::keep_preview_tab(s, &k_act, slot, &tab_click);
                    }
                    crate::workbench_host::activate_pane_tab(s, &k_act, slot, &tab_click, tx);
                })
                .on_drag(move |s: &mut WorkbenchState, drag, _tx| {
                    if (drag.dx.abs() > 6.0 || drag.dy.abs() > 6.0)
                        && let Some(w) = s.windows.get_mut(&k_drag)
                    {
                        w.sub.dragging_tab = Some((slot, tab_drag.clone()));
                    }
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
                .child(text(title).font(title_font).color(tc.label).truncate());
            if dirty {
                label_row = label_row.child(
                    el().size(5.0, 5.0)
                        .shrink_by(0.0)
                        .radius(3.0)
                        .fill(theme.accent),
                );
            }
            let mut split_pill = row()
                .key(format!("{}-tab-{}", slot.key(), tab.tab_key()))
                .w(148.0)
                .min_w(72.0)
                .max_w(180.0)
                .shrink()
                .h(25.0)
                .pl(4.0)
                .pr(8.0)
                .gap(4.0)
                .items_center()
                .radius(5.5)
                .clip_rounded(5.5)
                .cursor(rune::Cursor::Pointer)
                .fill(tc.fill)
                .hover(tc.hover)
                .child(
                    row()
                        .key(format!("{}-close-{}", slot.key(), tab.tab_key()))
                        .role("button")
                        .label(tr("tabs.close"))
                        .size(18.0, 18.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(3.5)
                        .hover(theme.hover)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::close_pane_tab_guarded(
                                s, &k_cls, slot, &tab_close, tx,
                            );
                        })
                        .child(
                            rune::icon(&glyphs::CLOSE, 10.5)
                                .color(tc.close_icon)
                                .a11y_hidden(),
                        ),
                )
                .child(label_row);
            if let Some((oy, blur, color)) = tc.shadow {
                split_pill = split_pill.shadow(oy, blur, color);
            }
            header_tabs = header_tabs.child(split_pill);
        }
    }

    let k_ov = window_key.to_owned();
    let k_close_pane = window_key.to_owned();
    let k_focus_pane = window_key.to_owned();
    let k_drop_pane = window_key.to_owned();
    let pane_header = row()
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .fill(theme.titlebar_bg())
        .border_sides(
            [0.0, 0.0, 1.0, 0.0],
            theme.rule.alpha(if is_focused { 0.55 } else { 0.30 }),
        )
        .child(header_tabs)
        .child(
            row()
                .key(format!("{}-tab-overflow", slot.key()))
                .role("button")
                .label(tr("shell.tab_overflow"))
                .size(22.0, 22.0)
                .shrink_by(0.0)
                .center()
                .radius(4.0)
                .hover(theme.hover)
                .on_press(move |s: &mut WorkbenchState| {
                    if let Some(w) = s.windows.get_mut(&k_ov) {
                        w.sub.tab_context_menu = None;
                        w.sub.tab_overflow_open = if w.sub.tab_overflow_open == Some(slot) {
                            None
                        } else {
                            Some(slot)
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
        .child(
            row()
                .key(format!("{}-close-pane", slot.key()))
                .role("button")
                .label(tr("menu.close_pane"))
                .size(22.0, 22.0)
                .shrink_by(0.0)
                .center()
                .radius(4.0)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::close_split_pane_guarded(s, &k_close_pane, slot, tx);
                })
                .child(
                    text("×")
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );

    let body = match active_tab {
        Some(crate::dock::PaneTab::Document(doc_id)) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Document,
            Some(doc_id),
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Pdf(path)) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Pdf(path),
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Resource(path)) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Resource(path),
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Folders) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::FolderBrowser,
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Problems) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Problems,
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Review) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Review,
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Settings) => {
            let backup_card = build_backup_settings_card(window_view, window_key, theme);
            crate::settings_host::panel_view_with_backup(window_view, cx, window_key, backup_card)
        }
        None => crate::view::workspace_empty_stage_view(state, window_view, window_key, theme),
    };

    let k_layout_pane = window_key.to_owned();
    col()
        .key(format!("{}-content", slot.key()))
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            let mut changed = false;
            if let Some(w) = s.windows.get_mut(&k_layout_pane) {
                let prev = w
                    .sub
                    .dock
                    .measured_pane_widths
                    .insert(slot, rect[2])
                    .unwrap_or(0.0);
                changed = (prev - rect[2]).abs() > 1.0;
            }
            if !changed {
                tx.live_only();
            }
        })
        .on_any_press(move |s: &mut WorkbenchState, _btn, ev, tx| {
            if ev.x >= 0.0
                && ev.y >= 0.0
                && ev.x <= ev.w
                && ev.y <= ev.h
                && let Some(w) = s.windows.get_mut(&k_focus_pane)
                && w.sub.dock.active_pane != slot
            {
                w.sub.dock.active_pane = slot;
                crate::workbench_host::sync_active_surface_from_dock(w);
            } else {
                tx.live_only();
            }
        })
        .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
            crate::workbench_host::handle_pane_file_drop(s, &k_drop_pane, Some(slot), paths, tx);
        })
        .child(pane_header)
        .child(body)
}

pub(crate) fn pane_tab_title(window_view: &WindowView<'_>, tab: &crate::dock::PaneTab) -> String {
    match tab {
        crate::dock::PaneTab::Document(id) => window_view
            .document_path(*id)
            .map_or_else(|| "Untitled".to_owned(), |p| p.file_name().to_owned()),
        crate::dock::PaneTab::Pdf(p) | crate::dock::PaneTab::Resource(p) => {
            p.file_name().to_owned()
        }
        crate::dock::PaneTab::Folders => tr("folders.title"),
        crate::dock::PaneTab::Problems => tr("panels.problems"),
        crate::dock::PaneTab::Review => tr("review.title"),
        crate::dock::PaneTab::Settings => tr("settings.title"),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_surface(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    _cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    surface: &ActiveSurface,
    doc_override: Option<DocumentId>,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let k_empty_drop = window_key.to_owned();
    let empty_with_drop = move || {
        let k = k_empty_drop.clone();
        crate::view::workspace_empty_stage_view(state, window_view, window_key, theme)
            .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
                crate::workbench_host::handle_pane_file_drop(s, &k, pane_slot, paths, tx);
            })
    };
    match surface {
        ActiveSurface::FolderBrowser => {
            let k_read = window_key.to_owned();
            let k_write = window_key.to_owned();
            let k_act = window_key.to_owned();
            crate::folders::view::<WorkbenchState>(
                state,
                theme,
                move |s| {
                    &s.windows
                        .get(&k_read)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .folder_browser
                },
                move |s| {
                    &mut s
                        .windows
                        .get_mut(&k_write)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .folder_browser
                },
                move |s, action, tx| dispatch_folder_action(s, &k_act, action, tx),
            )
        }
        ActiveSurface::Pdf(path) => {
            let Some(pdf) = window.sub.pdf_tabs.get(path) else {
                return empty_with_drop();
            };
            let p_get = path.clone();
            let p_mut = path.clone();
            let k_get = window_key.to_owned();
            let k_mut = window_key.to_owned();
            let k_act = window_key.to_owned();
            let loc = location_bar_for_path(
                state,
                window_key,
                path.as_str(),
                None,
                false,
                None,
                pane_slot,
                theme,
            );
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(loc)
                .child(crate::pdf_viewer::view::<WorkbenchState>(
                    pdf,
                    theme,
                    move |s| {
                        s.windows
                            .get(&k_get)
                            .and_then(|w| w.sub.pdf_tabs.get(&p_get))
                            .unwrap_or_else(|| unreachable!("pdf tab exists"))
                    },
                    move |s| {
                        s.windows
                            .get_mut(&k_mut)
                            .and_then(|w| w.sub.pdf_tabs.get_mut(&p_mut))
                            .unwrap_or_else(|| unreachable!("pdf tab exists"))
                    },
                    move |s, action, tx| dispatch_pdf_action(s, &k_act, action, tx),
                ))
        }
        ActiveSurface::Resource(path) => {
            let Some(tab) = window.sub.resource_tabs.get(path) else {
                return empty_with_drop();
            };
            let p_mut = path.clone();
            let k_mut = window_key.to_owned();
            let k_act = window_key.to_owned();
            let loc = location_bar_for_path(
                state,
                window_key,
                path.as_str(),
                None,
                false,
                None,
                pane_slot,
                theme,
            );
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(loc)
                .child(crate::resource_viewer::view::<WorkbenchState>(
                    tab,
                    theme,
                    move |s| {
                        s.windows
                            .get_mut(&k_mut)
                            .and_then(|w| w.sub.resource_tabs.get_mut(&p_mut))
                            .unwrap_or_else(|| unreachable!("resource tab exists"))
                    },
                    move |s, action, tx| dispatch_resource_action(s, &k_act, action, tx),
                ))
        }
        ActiveSurface::Problems => {
            let k_get = window_key.to_owned();
            let k_cmd = window_key.to_owned();
            crate::problems::view::<WorkbenchState>(
                state,
                theme,
                move |s| {
                    &s.windows
                        .get(&k_get)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .problems
                },
                move |s, cmd, tx| dispatch_problems_command(s, &k_cmd, cmd, tx),
            )
        }
        ActiveSurface::Review => {
            let k_get = window_key.to_owned();
            let k_mut = window_key.to_owned();
            let k_cmd = window_key.to_owned();
            crate::review::view::<WorkbenchState>(
                state,
                theme,
                move |s| {
                    &s.windows
                        .get(&k_get)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .review
                },
                move |s| {
                    &mut s
                        .windows
                        .get_mut(&k_mut)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .review
                },
                move |s, cmd, tx| dispatch_review_command(s, &k_cmd, cmd, tx),
            )
        }
        ActiveSurface::Document | ActiveSurface::Settings => {
            let active = doc_override.or_else(|| window_view.active_document());
            let Some(doc_id) = active else {
                return empty_with_drop();
            };
            let rel_path = window_view.document_path(doc_id).map_or("", |p| p.as_str());
            let is_focused = pane_slot.is_none_or(|s| s == window.sub.dock.active_pane);
            let conflict_banner_visible = is_focused
                && window.sub.autosave.is_conflicted(doc_id)
                && !window.sub.hidden_conflict_docs.contains(&doc_id);
            let save_state =
                if window.sub.autosave.is_conflicted(doc_id) && !conflict_banner_visible {
                    Some(DocumentSaveState::Conflict)
                } else if window.sub.save_flow.is_saving(doc_id) {
                    Some(DocumentSaveState::Saving)
                } else if let Some(err) = window.sub.save_errors.get(&doc_id) {
                    Some(DocumentSaveState::Failed(err.clone()))
                } else if window_view.document_is_dirty(doc_id).unwrap_or(false) {
                    Some(DocumentSaveState::Unsaved)
                } else {
                    Some(DocumentSaveState::Saved)
                };
            let is_md = window_view
                .document_path(doc_id)
                .is_some_and(|p| p.is_markdown());
            let projection_slot = if is_md {
                let is_focused = pane_slot.is_none_or(|s| s == window.sub.dock.active_pane);
                let pfx = match pane_slot {
                    Some(slot) if !is_focused => format!("{}-", slot.key()),
                    _ => String::new(),
                };
                let proj = window_view
                    .document_and_pane_in_slot(pane_slot, doc_id)
                    .map(|(_, pane, _)| pane.projection())
                    .or_else(|| window_view.projection())
                    .unwrap_or(pica_editor::ProjectionPolicy::RawSource);
                let proj_ctrl =
                    crate::view::projection_control(window_key, pane_slot, &pfx, proj, theme);
                if is_focused {
                    let compact_actions = estimated_pane_width(window, pane_slot) < 560.0;
                    let formatter_enabled = window
                        .settings_panel
                        .applied_settings()
                        .plugins
                        .enabled(plugin_ids::FORMATTER);
                    let is_read_only = matches!(proj, pica_editor::ProjectionPolicy::Reading);
                    let mut right_tools = row().shrink_by(0.0).items_center().gap(4.0);
                    if formatter_enabled && !is_read_only {
                        let k_fmt = window_key.to_owned();
                        let fmt_label = tr("shell.format_short");
                        let fmt_shortcut = if cfg!(target_os = "macos") {
                            "⌥⇧F"
                        } else {
                            "Alt+Shift+F"
                        };
                        let fmt_tip = format!("{fmt_label} ({fmt_shortcut})");
                        let mut fmt_btn = row()
                            .key("format-doc-btn")
                            .role("button")
                            .label(fmt_label.clone())
                            .help(fmt_tip)
                            .focusable(true)
                            .h(24.0)
                            .px(if compact_actions { 5.5 } else { 7.0 })
                            .gap(4.0)
                            .items_center()
                            .radius(5.0)
                            .cursor(Cursor::Pointer)
                            .hover(theme.hover)
                            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                format_active_document_with_feedback(s, &k_fmt, tx);
                            })
                            .child(icon(&glyphs::SPARKLE, 13.0).color(theme.muted));
                        if !compact_actions {
                            fmt_btn = fmt_btn.child(
                                text(fmt_label)
                                    .font(TextStyle::new(11.5, 460.0).lh(14.0))
                                    .color(theme.muted)
                                    .a11y_hidden(),
                            );
                        }
                        right_tools = right_tools.child(fmt_btn);
                    }
                    let k_hist = window_key.to_owned();
                    let hist_label = tr("history.button");
                    let mut hist_btn = row()
                        .key("history-open-btn")
                        .role("button")
                        .label(hist_label.clone())
                        .help(hist_label.clone())
                        .focusable(true)
                        .h(24.0)
                        .px(if compact_actions { 5.5 } else { 7.0 })
                        .gap(4.0)
                        .items_center()
                        .radius(5.0)
                        .cursor(Cursor::Pointer)
                        .hover(theme.hover)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::open_local_history_dialog(s, &k_hist, tx);
                        })
                        .child(icon(&crate::local_history::ICON_HISTORY, 13.0).color(theme.muted));
                    if !compact_actions {
                        hist_btn = hist_btn.child(
                            text(hist_label)
                                .font(TextStyle::new(11.5, 460.0).lh(14.0))
                                .color(theme.muted)
                                .a11y_hidden(),
                        );
                    }
                    Some(right_tools.child(hist_btn).child(proj_ctrl))
                } else {
                    Some(proj_ctrl)
                }
            } else {
                None
            };
            let loc = location_bar_for_path(
                state,
                window_key,
                rel_path,
                save_state,
                is_md,
                projection_slot,
                pane_slot,
                theme,
            );
            let conflict_banner =
                disk_conflict_banner_view(state, window_view, window_key, doc_id, theme);
            let mut surface_col = col()
                .key("document-surface-col")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(loc)
                .child(conflict_banner)
                .child(crate::view::document_view(
                    state,
                    window_view,
                    window_key,
                    doc_id,
                    pane_slot,
                    theme,
                    window.display_scale.max(1.0),
                    overlays,
                ));
            if let Some(flash) = window.sub.doc_flash.filter(|f| f.doc_id == doc_id)
                && pane_slot.is_none_or(|s| s == window.sub.dock.active_pane)
            {
                surface_col =
                    surface_col.child(doc_action_toast_view(window_key, flash.kind, theme));
            }
            surface_col
        }
    }
}

fn doc_action_toast_view(window_key: &str, kind: DocFlashKind, theme: WorkbenchTheme) -> El {
    let (glyph, tone, label) = match kind {
        DocFlashKind::Saved => (&glyphs::CHECK, theme.saved, tr("save_state.saved")),
        DocFlashKind::Formatted => (&glyphs::CHECK, theme.saved, tr("shell.formatted")),
        DocFlashKind::AlreadyFormatted => {
            (&glyphs::CHECK, theme.saved, tr("shell.format_unchanged"))
        }
        DocFlashKind::ReadOnly => (&glyphs::LOCK, theme.warning, tr("shell.format_read_only")),
    };
    let k_dismiss = window_key.to_owned();
    let pill = crate::theme::frosted_surface(
        row()
            .key("doc-action-toast")
            .role("status")
            .label(label.clone())
            .cursor(Cursor::Pointer)
            .h(28.0)
            .max_w(280.0)
            .min_w(0.0)
            .px(12.0)
            .gap(6.0)
            .items_center()
            .hover_fill(theme.raised.alpha(if theme.dark { 0.96 } else { 0.98 }))
            .on_press(move |s: &mut WorkbenchState| {
                dismiss_doc_flash(s, &k_dismiss);
            })
            .child(icon(glyph, 13.0).color(tone).shrink_by(0.0))
            .child(
                text(label)
                    .font(TextStyle::new(12.0, 500.0).lh(16.0))
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            ),
        theme,
        999.0,
    )
    .transition(
        Transition::move_edge(Edge::Top)
            .combined(Transition::opacity())
            .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH)),
    );

    row()
        .key("doc-action-toast-anchor")
        .pin(Some(0.0), Some(42.0), Some(0.0), None)
        .justify_center()
        .wheel_passes_below()
        .child(pill)
}

fn estimated_pane_width(
    window: &crate::state::WindowState,
    pane_slot: Option<crate::dock::PaneSlotId>,
) -> f32 {
    let inspector_w = if outline_inspector_visible(window) {
        window.outline_inspector_width
    } else {
        0.0
    };
    let sidebar_w = if window.sub.sidebar_collapsed && !window.search_open {
        0.0
    } else {
        window.sub.sidebar_width
    };
    let total_main_w = (window.sub.viewport_width - 42.0 - inspector_w - sidebar_w).max(240.0);
    window.sub.dock.slot_width(pane_slot, total_main_w)
}

#[allow(clippy::too_many_arguments)]
fn location_bar_for_path(
    state: &WorkbenchState,
    window_key: &str,
    relative_path: &str,
    save_state: Option<DocumentSaveState>,
    _is_markdown: bool,
    projection_slot: Option<El>,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
) -> El {
    let Some(window) = state.windows.get(window_key) else {
        return el();
    };
    let workspace_name = state
        .workspace
        .root()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Workspace")
        .to_owned();
    let pane_width = estimated_pane_width(window, pane_slot);
    let is_focused = pane_slot.is_none_or(|s| s == window.sub.dock.active_pane);
    let key_prefix = match pane_slot {
        Some(slot) if !is_focused => format!("{}-", slot.key()),
        _ => String::new(),
    };
    let is_preview = pane_slot
        .and_then(|s| window.sub.dock.panes.get(&s))
        .or_else(|| window.sub.dock.active())
        .is_some_and(|p| p.active_tab().is_some_and(|t| p.is_preview(t)));
    let mode = match window.sub.session_mode {
        crate::workbench_host::WindowSessionMode::Workspace => LocationBarMode::Workspace,
        crate::workbench_host::WindowSessionMode::SingleFile { .. } => LocationBarMode::SingleFile,
        crate::workbench_host::WindowSessionMode::QuickNote { .. } => LocationBarMode::QuickNote,
    };
    let props = LocationBarProps {
        workspace_name,
        relative_path: relative_path.to_owned(),
        return_origin: window.sub.return_origin.clone(),
        can_go_back: window.sub.dock.history.has_previous(),
        can_go_forward: window.sub.dock.history.has_next(),
        key_prefix,
        save_state,
        is_preview,
        pane_width,
        mode,
    };
    let k_act = window_key.to_owned();
    crate::document_location::view_with_projection::<WorkbenchState>(
        &props,
        projection_slot,
        theme,
        move |s, action, tx| {
            dispatch_location_action(s, &k_act, action, tx);
        },
    )
}

/// Resolves the visible primary surface, treating a closed Settings panel as
/// returning to `ActiveSurface::Document` even when closed from its own button.
#[must_use]
pub(crate) fn effective_surface(window: &crate::state::WindowState) -> ActiveSurface {
    if window.settings_panel.is_open() {
        ActiveSurface::Settings
    } else if matches!(window.sub.active_surface, ActiveSurface::Settings) {
        ActiveSurface::Document
    } else {
        window.sub.active_surface.clone()
    }
}

/// Renders the bottom status bar combining `status_chrome::status_bar_view`
/// (with Task Center + Notification Center popovers) and the preserved
/// `document-status` / `status-message` notice region.
pub(crate) fn status_bar_section(
    _state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    active: Option<DocumentId>,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let plugins = window.settings_panel.applied_settings().plugins;
    let surface = effective_surface(window);
    let dirty = active.is_some_and(|id| window_view.document_is_dirty(id).unwrap_or(false));
    let target = match &surface {
        ActiveSurface::Document => active.and_then(|id| {
            let (doc, pane) = window_view.document_and_pane(id)?;
            let primary = pane.selections().primary();
            let caret = primary.head;
            let total = window
                .sub
                .doc_word_stats
                .peek(id, doc.revision())
                .unwrap_or_else(|| crate::usage_stats::count_text_stats(&doc.text().to_string()));
            let selected_words = (!primary.is_empty()).then(|| {
                let slice = doc.text().slice(primary.range());
                crate::usage_stats::count_text_stats(slice.as_ref()).words
            });
            Some(
                ActiveTargetStatus::from_editor_rope(doc.text(), caret).with_word_count(
                    crate::usage_stats::ActiveDocWordCount {
                        total,
                        selected_words,
                    },
                ),
            )
        }),
        ActiveSurface::Pdf(path) => window.sub.pdf_tabs.get(path).map(|pdf| {
            let zoom = match pdf.zoom() {
                crate::pdf_viewer::PdfZoomMode::FitWidth => PdfZoomDisplay::FitWidth,
                crate::pdf_viewer::PdfZoomMode::FitPage => PdfZoomDisplay::FitPage,
                crate::pdf_viewer::PdfZoomMode::Custom(scale) => {
                    PdfZoomDisplay::Percent((scale * 100.0).round().clamp(10.0, 500.0) as u16)
                }
            };
            ActiveTargetStatus::Pdf(PdfStatusInfo {
                page: pdf.current_page(),
                page_count: pdf.page_count().max(1),
                zoom,
            })
        }),
        ActiveSurface::Resource(path) => window
            .sub
            .resource_tabs
            .get(path)
            .and_then(|r| r.media_kind())
            .map(ActiveTargetStatus::Media),
        _ => None,
    };

    let feishu_status = window.sub.cached_feishu_status;

    let props = StatusBarProps {
        viewport_width: window.sub.viewport_width,
        plugins,
        problem_count: window.sub.problems.badge_count(),
        review_pending_count: window.sub.review.pending_count(),
        feishu_status,
        target,
    };

    let k_act = window_key.to_owned();
    let rich_bar = status_bar_view::<WorkbenchState>(
        &props,
        &window.sub.tasks,
        &window.sub.notifications,
        theme,
        overlays,
        move |s, action, tx| dispatch_status_action(s, &k_act, action, tx),
    );

    // Keep the semantic `document-status` / `status-message` ARIA surface at
    // zero height (no giant full-width bottom bar). Save feedback renders as a
    // compact top-right corner checkmark badge (`✓ Saved`), and non-save notices
    // render as a compact dismissible floating pill in `mount_overlays`.
    let status_text = window.notice.as_deref().or_else(|| window_view.status());
    let save_state = match active {
        Some(_) if dirty => tr("shell.unsaved_changes"),
        Some(_) => tr("save_state.saved"),
        None => tr("outline.no_document"),
    };
    let display_msg = status_text.map_or(save_state, str::to_owned);

    col()
        .key("document-status")
        .role("status")
        .label(display_msg.clone())
        .w_full()
        .child(
            row()
                .w_full()
                .h(0.0)
                .opacity(0.0)
                .child(text(display_msg).key("status-message").font(theme.detail)),
        )
        .child(rich_bar)
}

/// Mounts all floating modal dialogs, drawers, popovers, and the Toast stack
/// into `overlays` for `rune_kit::root`.
pub(crate) fn mount_overlays(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let applied = window.settings_panel.applied_settings();
    let plugins: &PluginSettings = &applied.plugins;

    // 1. Quick Open (`Mod+P`)
    if window.sub.quick_open.is_open() {
        let k_lens = window_key.to_owned();
        let k_act = window_key.to_owned();
        let k_close = window_key.to_owned();
        if let Some(el) = crate::quick_open::view_with_width::<WorkbenchState>(
            &window.sub.quick_open,
            theme,
            true,
            window.sub.viewport_width,
            move |s| {
                &mut s
                    .windows
                    .get_mut(&k_lens)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .quick_open
            },
            move |s, action, tx| dispatch_quick_open_action(s, &k_act, action, tx),
            move |s, tx| {
                if let Some(w) = s.windows.get_mut(&k_close) {
                    w.sub.quick_open.close();
                }
                tx.focus(crate::view::EDITOR_KEY, false);
            },
        ) {
            overlays.push(el);
        }
    }

    // 2. Command Palette (`Mod+Shift+P` / `Mod+K`)
    if window.palette.is_open() {
        overlays.push(crate::view::palette_view(window_view, cx));
    }

    // 3. Single-Document Export Drawer (`document_export` plugin)
    if window.sub.export_panel.is_open() {
        let k_lens = window_key.to_owned();
        let k_start = window_key.to_owned();
        let k_over = window_key.to_owned();
        let k_set = window_key.to_owned();
        let k_close = window_key.to_owned();
        let actions = ExportPanelActions::<WorkbenchState> {
            start: Rc::new(move |s, _| {
                if let Some(w) = s.windows.get_mut(&k_start) {
                    let _ = w.sub.export_panel.start_export(&s.workspace);
                }
            }),
            confirm_overwrite: Rc::new(move |s, _| {
                if let Some(w) = s.windows.get_mut(&k_over) {
                    w.sub.export_panel.confirm_overwrite(&s.workspace);
                }
            }),
            open_settings: Rc::new(move |s, tx| {
                crate::workbench_host::dispatch_command_effect(
                    s,
                    &k_set,
                    crate::commands::CommandEffect::Settings,
                    tx,
                );
            }),
            close: Rc::new(move |s, tx| {
                if let Some(w) = s.windows.get_mut(&k_close) {
                    w.sub.export_panel.close();
                }
                tx.focus(crate::view::EDITOR_KEY, false);
            }),
        };
        if let Some(panel_el) = crate::export_panel::view::<WorkbenchState>(
            &window.sub.export_panel,
            theme,
            move |s| {
                &mut s
                    .windows
                    .get_mut(&k_lens)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .export_panel
            },
            actions,
            overlays,
        ) {
            overlays.push(panel_el);
        }
    }

    // 4. Site Visibility Dialog (`site_publishing` plugin)
    if window.sub.site_visibility.is_open() {
        let k_read = window_key.to_owned();
        let k_write = window_key.to_owned();
        let k_saved = window_key.to_owned();
        let k_cancel = window_key.to_owned();
        crate::site_visibility::view::<WorkbenchState>(
            &window.sub.site_visibility,
            theme,
            move |s| {
                &s.windows
                    .get(&k_read)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .site_visibility
            },
            move |s| {
                &mut s
                    .windows
                    .get_mut(&k_write)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .site_visibility
            },
            SiteVisibilityActions {
                on_saved: Rc::new(move |s, _| {
                    let site_enabled = s.windows.get(&k_saved).is_some_and(|w| {
                        w.settings_panel
                            .applied_settings()
                            .plugins
                            .enabled(plugin_ids::SITE_PUBLISHING)
                    });
                    if let Some(w) = s.windows.get_mut(&k_saved) {
                        w.sub.site_export.on_visibility_saved();
                        w.sub
                            .files_panel
                            .sync_from_session(&s.workspace, site_enabled);
                    }
                }),
                on_cancelled: Rc::new(move |s| {
                    if let Some(w) = s.windows.get_mut(&k_cancel) {
                        w.sub.site_export.on_visibility_cancelled();
                    }
                }),
            },
            overlays,
        );
    }

    // 5. Static Site Export Confirmation & Progress Dialog
    {
        let k_lens = window_key.to_owned();
        let k_manage = window_key.to_owned();
        let k_term = window_key.to_owned();
        crate::site_export::view::<WorkbenchState>(
            &window.sub.site_export,
            theme,
            move |s| {
                &mut s
                    .windows
                    .get_mut(&k_lens)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .site_export
            },
            SiteExportActions {
                on_manage: Rc::new(move |s, root, config, tx| {
                    if let Some(w) = s.windows.get_mut(&k_manage)
                        && let Err(err) = w.sub.site_visibility.open_async(root, config)
                    {
                        w.sub.toasts.push_error(err, tx.clock(), Some(tx));
                    }
                }),
                on_terminal: Rc::new(move |s, ev, tx| {
                    let toast = crate::site_export::terminal_toast(&ev);
                    if let Some(w) = s.windows.get_mut(&k_term) {
                        w.sub.toasts.push_info(toast.message, tx.clock(), Some(tx));
                    }
                }),
            },
            overlays,
        );
    }

    // 6. Disk Conflict / Crash Recovery Comparison Dialog
    if window.sub.comparison.is_open() {
        let k_get = window_key.to_owned();
        let k_mut = window_key.to_owned();
        let k_res = window_key.to_owned();
        crate::comparison::view::<WorkbenchState>(
            state,
            &window.sub.comparison,
            theme,
            overlays,
            move |s| {
                &s.windows
                    .get(&k_get)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .comparison
            },
            move |s| {
                &mut s
                    .windows
                    .get_mut(&k_mut)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .comparison
            },
            move |s, resolution, tx| dispatch_comparison_resolution(s, &k_res, resolution, tx),
        );
    }

    // 7. Feishu Sync Modals (`feishu` plugin)
    if plugins.enabled(plugin_ids::FEISHU) {
        let k_get = window_key.to_owned();
        let k_mut = window_key.to_owned();
        let k_disp = window_key.to_owned();
        crate::feishu_panel::modal_view::<WorkbenchState>(
            state,
            theme,
            move |s| {
                &s.windows
                    .get(&k_get)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .feishu
            },
            move |s| {
                &mut s
                    .windows
                    .get_mut(&k_mut)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .feishu
            },
            move |s, tx| {
                let cli_path = s
                    .windows
                    .get(&k_disp)
                    .map(|w| w.settings_panel.applied_settings().feishu.cli_path)
                    .unwrap_or_default();
                let actions = s
                    .windows
                    .get_mut(&k_disp)
                    .map(|w| w.sub.feishu.drain(&mut s.workspace, &cli_path))
                    .unwrap_or_default();
                for act in actions {
                    dispatch_feishu_action(s, &k_disp, act, tx);
                }
            },
            overlays,
        );
    }

    // 8. GitHub Sign-In / Create Repo / Publish Docs Site Dialogs
    if plugins.enabled(plugin_ids::GITHUB) {
        state
            .app
            .github
            .overlays_view(theme, overlays, |s: &mut WorkbenchState| &mut s.app.github);
    }

    // 9. 5-Step Schema-Driven Publish Wizard (`site_publishing` plugin)
    if plugins.enabled(plugin_ids::SITE_PUBLISHING) {
        let k_wiz = window_key.to_owned();
        window
            .sub
            .publish_wizard
            .overlay_view::<WorkbenchState, _>(theme, overlays, move |s| {
                &mut s
                    .windows
                    .get_mut(&k_wiz)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .publish_wizard
            });
    }

    // 10. Diagnostic QuickFix Popover (`markdown_checks` plugin)
    if plugins.enabled(plugin_ids::MARKDOWN_CHECKS)
        && let Some(popover) = &window.sub.quickfix_popover
        && let Some(row) = window
            .sub
            .problems
            .active_rows()
            .get(popover.diagnostic_index)
    {
        let diag_idx = popover.diagnostic_index;
        let anchor_key = popover.anchor_key.clone();
        let k_apply = window_key.to_owned();
        let k_close = window_key.to_owned();
        overlays.push(crate::editor_decorations::quickfix_popover_view::<
            WorkbenchState,
        >(
            &anchor_key,
            &row.diagnostic,
            theme,
            move |s, fix_index, tx| {
                let res = s.windows.get_mut(&k_apply).map(|w| {
                    w.sub
                        .problems
                        .apply_active_quickfix_in(&mut s.workspace, diag_idx, fix_index)
                });
                if let Some(Err(err)) = res
                    && let Some(w) = s.windows.get_mut(&k_apply)
                {
                    w.sub
                        .toasts
                        .push_error(err.to_string(), tx.clock(), Some(tx));
                }
                if let Some(w) = s.windows.get_mut(&k_apply) {
                    w.sub.quickfix_popover = None;
                }
            },
            move |s, _| {
                if let Some(w) = s.windows.get_mut(&k_close) {
                    w.sub.quickfix_popover = None;
                }
            },
        ));
    }

    // 10a. Footnote & Glossary Term Popover (`El::anchored_fit` frosted card)
    if let Some(popover) = &window.sub.definition_popover {
        let k_jump = window_key.to_owned();
        let k_close = window_key.to_owned();
        let math_opt = plugins
            .enabled(plugin_ids::MATH_PREVIEW)
            .then_some((&state.app.islands.math, window.display_scale.max(1.0)));
        overlays.push(
            crate::definitions::definition_popover_view::<WorkbenchState>(
                popover,
                math_opt,
                theme,
                move |s, offset, tx| {
                    {
                        use crate::state::WindowHost as _;
                        let _ = s.route(&k_jump, |w| {
                            w.select_buffer_range(offset..offset, false);
                        });
                    }
                    if let Some(w) = s.windows.get_mut(&k_jump) {
                        w.sub.definition_popover = None;
                    }
                    tx.focus(crate::view::EDITOR_KEY, false);
                    crate::view::scroll_to_caret_smooth(s, &k_jump, tx);
                },
                move |s, _| {
                    if let Some(w) = s.windows.get_mut(&k_close) {
                        w.sub.definition_popover = None;
                    }
                },
            ),
        );
    }

    // 10a2. Local History Timeline & Three-View Editorial Diff
    if window.sub.history_ui.open
        && let Some(doc_id) = window.active_document_id()
        && let Some(rel_path) = state.workspace.document_path(doc_id)
        && let Some(doc) = state.workspace.document(doc_id)
    {
        let doc_title = rel_path.file_name().to_owned();
        let live_text = doc.text().to_string();
        let snapshots = window.sub.local_history.snapshots(rel_path.as_str());
        let read_only = window
            .active_pane_id(doc_id)
            .and_then(|pid| doc.pane(pid))
            .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
        let k_dismiss = window_key.to_owned();
        let k_hist = window_key.to_owned();
        overlays.push(crate::local_history::local_history_overlay_view::<
            WorkbenchState,
        >(
            &doc_title,
            &live_text,
            snapshots,
            &window.sub.history_ui,
            read_only,
            theme,
            move |s| {
                if let Some(w) = s.windows.get_mut(&k_dismiss) {
                    w.sub.history_ui.open = false;
                }
            },
            move |s, action, tx| {
                crate::workbench_host::handle_history_action(s, &k_hist, action, tx);
            },
        ));
    }

    // 10b. Move Quick Note / Single File to Workspace Modal
    if let Some(modal) = window.sub.move_to_workspace_modal.as_ref() {
        overlays.push(move_to_workspace_modal_view(
            state, window, modal, window_key, theme,
        ));
    }

    // 10b2. Document Location Breadcrumb Sibling Switcher Popover
    if let Some(popover) = window.sub.location_siblings.as_ref() {
        mount_location_siblings_popover(popover, window_key, theme, overlays);
    }

    // 10c. Discard Recovery Draft Confirmation Dialog
    if let Some(draft) = window.sub.discard_recovery_confirm.clone() {
        let kit = theme.kit();
        let k_cancel = window_key.to_owned();
        let k_close = window_key.to_owned();
        let k_confirm = window_key.to_owned();
        let body = crate::i18n::text(
            "recovery.discard_confirm",
            &[("path".to_owned(), draft.path.as_str().to_owned())],
            &format!(
                "Permanently delete the recovery draft for {}? This cannot be undone.",
                draft.path.as_str()
            ),
        );
        let footer = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new(tr("documents.cancel"))
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut WorkbenchState| {
                        if let Some(w) = s.windows.get_mut(&k_cancel) {
                            w.sub.discard_recovery_confirm = None;
                        }
                    })
                    .build(&kit)
                    .key("recovery-discard-cancel"),
            )
            .child(
                Button::new(tr("shell.discard"))
                    .variant(ButtonVariant::Danger)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        crate::workbench_host::confirm_discard_recovery_draft(s, &k_confirm, tx);
                    })
                    .build(&kit)
                    .key("recovery-discard-confirm"),
            );
        Dialog::new("recovery-discard-dialog", tr("recovery.discard_title"))
            .open(true)
            .width(440.0)
            .child(
                text(body)
                    .font(theme.ui)
                    .color(theme.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .footer(footer)
            .on_close(move |s: &mut WorkbenchState| {
                if let Some(w) = s.windows.get_mut(&k_close) {
                    w.sub.discard_recovery_confirm = None;
                }
            })
            .build(&kit, overlays);
    }

    // 10c. Unsaved Changes Save / Don't Save / Cancel Modal
    if let Some(prompt) = window.sub.unsaved_prompt.clone() {
        let kit = theme.kit();
        let (title, save_label, discard_label) = if prompt.documents.len() == 1 {
            let name = state
                .workspace
                .document_path(prompt.documents[0])
                .map_or("Untitled", |p| p.file_name());
            (
                crate::i18n::text(
                    "documents.save_changes",
                    &[("name".to_owned(), name.to_owned())],
                    &format!("Save changes to {name}?"),
                ),
                tr("documents.save"),
                tr("documents.dont_save"),
            )
        } else {
            (
                tr("documents.unsaved"),
                tr("documents.save_all"),
                tr("documents.discard"),
            )
        };
        let names: Vec<String> = prompt
            .documents
            .iter()
            .filter_map(|&id| {
                state
                    .workspace
                    .document_path(id)
                    .map(|p| p.as_str().to_owned())
            })
            .collect();
        let mut body = col().w_full().min_w(0.0).gap(8.0).child(
            text(tr("documents.save_changes_detail"))
                .font(theme.ui)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
        if names.len() > 1 {
            let mut list = col().w_full().min_w(0.0).gap(4.0).pl(8.0);
            for path in names {
                list = list.child(
                    text(format!("• {path}"))
                        .font(theme.detail)
                        .color(theme.ink)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                );
            }
            body = body.child(list);
        }

        let k_dont = window_key.to_owned();
        let k_cancel = window_key.to_owned();
        let k_close = window_key.to_owned();
        let k_save = window_key.to_owned();
        let footer = row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                Button::new(discard_label)
                    .variant(ButtonVariant::Danger)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        crate::workbench_host::resolve_unsaved_prompt(
                            s,
                            &k_dont,
                            crate::workbench_host::UnsavedPromptChoice::DontSave,
                            tx,
                        );
                    })
                    .build(&kit)
                    .key("unsaved-prompt-dont-save"),
            )
            .child(
                row()
                    .items_center()
                    .gap(8.0)
                    .child(
                        Button::new(tr("documents.cancel"))
                            .variant(ButtonVariant::Ghost)
                            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                crate::workbench_host::resolve_unsaved_prompt(
                                    s,
                                    &k_cancel,
                                    crate::workbench_host::UnsavedPromptChoice::Cancel,
                                    tx,
                                );
                            })
                            .build(&kit)
                            .key("unsaved-prompt-cancel"),
                    )
                    .child(
                        Button::new(save_label)
                            .variant(ButtonVariant::Submit)
                            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                crate::workbench_host::resolve_unsaved_prompt(
                                    s,
                                    &k_save,
                                    crate::workbench_host::UnsavedPromptChoice::Save,
                                    tx,
                                );
                            })
                            .build(&kit)
                            .key("unsaved-prompt-save"),
                    ),
            );
        Dialog::new(
            "unsaved-prompt-dialog",
            crate::text_bounds::soft_break_unbreakable(&title),
        )
        .open(true)
        .width(460.0)
        .child(body)
        .footer(footer)
        .on_close(move |s: &mut WorkbenchState| {
            if let Some(w) = s.windows.get_mut(&k_close) {
                w.sub.unsaved_prompt = None;
            }
        })
        .build(&kit, overlays);
    }

    // 10d. Tab Right-Click Context Menu (`tabs.*`)
    if let Some(ctx_menu) = window.sub.tab_context_menu.clone() {
        mount_tab_context_menu_overlay(state, window_view, window_key, &ctx_menu, theme, overlays);
    }

    // 10e. Open Tabs Overflow Dropdown (`shell.tab_overflow`)
    if let Some(ov_slot) = window.sub.tab_overflow_open {
        mount_tab_overflow_overlay(window_view, window_key, ov_slot, theme, overlays);
    }

    // 10f. Compact dismissible floating pill for non-save window status notices
    // (when no modal prompt or toast stack is already presenting feedback).
    if window.sub.unsaved_prompt.is_none()
        && window.sub.toasts.is_empty()
        && let Some(raw_status) = window.notice.as_deref().or_else(|| window_view.status())
        && !raw_status.starts_with("Saved ")
    {
        let is_error = window.status_is_error
            || raw_status.starts_with("could not")
            || raw_status.starts_with("save changes before closing")
            || raw_status.starts_with("Save unsaved changes")
            || raw_status.starts_with("not a Markdown document")
            || raw_status.contains("outside the workspace");
        let kit = theme.kit();
        let tone = if is_error { theme.error } else { theme.muted };
        let k_dismiss = window_key.to_owned();
        let pill = row()
            .key("status-notice-pill")
            .role("status")
            .max_w(380.0)
            .min_w(0.0)
            .px(10.0)
            .py(6.0)
            .gap(8.0)
            .items_center()
            .child(
                icon(
                    if is_error {
                        &glyphs::WARNING
                    } else {
                        &glyphs::INFO
                    },
                    13.0,
                )
                .color(tone),
            )
            .child(
                text(raw_status)
                    .font(theme.detail)
                    .color(if is_error { theme.error } else { theme.ink })
                    .wrap_anywhere()
                    .max_lines(2)
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                rune_kit::IconButton::new(&glyphs::CLOSE)
                    .variant(rune_kit::IconButtonVariant::GhostMuted)
                    .control_size(rune_kit::ControlSize::Small)
                    .label(tr("components.close"))
                    .help(tr("components.close"))
                    .on_press(move |s: &mut WorkbenchState| {
                        if let Some(w) = s.windows.get_mut(&k_dismiss) {
                            w.status = None;
                            w.notice = None;
                            w.status_is_error = false;
                        }
                    })
                    .build(&kit)
                    .key("status-notice-dismiss"),
            );
        overlays.push(crate::theme::frosted_surface(pill, theme, 8.0).pin(
            None,
            None,
            Some(16.0),
            Some(crate::status_chrome::STATUS_BAR_HEIGHT + 12.0),
        ));
    }

    // 11. Toast Stack (always mounted last so toasts float cleanly on top)
    let k_toast = window_key.to_owned();
    let k_res_act = window_key.to_owned();
    overlays.push(window.sub.toasts.view::<WorkbenchState>(
        theme,
        window.sub.toasts.last_clock(),
        move |s| {
            &mut s
                .windows
                .get_mut(&k_toast)
                .unwrap_or_else(|| unreachable!("window exists"))
                .sub
                .toasts
        },
        move |s, action, tx| dispatch_result_action(s, &k_res_act, action, tx),
    ));
}

/// Renders the top Disk Conflict banner when the active document diverged on disk
/// and the user has not explicitly hidden the notice.
fn disk_conflict_banner_view(
    _state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    doc_id: DocumentId,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    if !window.sub.autosave.is_conflicted(doc_id)
        || window.sub.hidden_conflict_docs.contains(&doc_id)
    {
        return el().key("disk-conflict-banner-empty");
    }
    let name = window_view
        .document_path(doc_id)
        .map_or("Document", |p| p.file_name());
    let msg = crate::i18n::text(
        "shell.disk_conflict",
        &[("name".to_owned(), name.to_owned())],
        &format!("{name} changed on disk. Your unsaved edits were kept."),
    );
    let kit = theme.kit();
    let k_cmp = window_key.to_owned();
    let k_load = window_key.to_owned();
    let k_save = window_key.to_owned();
    let k_hide = window_key.to_owned();

    row()
        .key("disk-conflict-banner")
        .role("alert")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .justify_between()
        .fill(theme.warning.alpha(if theme.dark { 0.16 } else { 0.10 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.warning.alpha(0.35))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(icon(&glyphs::WARNING, 15.0).color(theme.warning))
                .child(
                    text(msg)
                        .key("disk-conflict-message")
                        .font(theme.detail)
                        .color(theme.ink)
                        .truncate(),
                ),
        )
        .child(
            row()
                .shrink()
                .gap(6.0)
                .items_center()
                .child(
                    Button::new(tr("save_state.compare_versions"))
                        .variant(ButtonVariant::Submit)
                        .on_press(move |s: &mut WorkbenchState| {
                            crate::workbench_host::open_disk_comparison_for(s, &k_cmp, doc_id);
                        })
                        .build(&kit)
                        .key("disk-conflict-compare"),
                )
                .child(
                    Button::new(tr("shell.load_disk"))
                        .variant(ButtonVariant::Neutral)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::load_disk_for_conflict(s, &k_load, doc_id, tx);
                        })
                        .build(&kit)
                        .key("disk-conflict-load-disk"),
                )
                .child(
                    Button::new(tr("shell.save_as"))
                        .variant(ButtonVariant::Outline)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::open_save_as_dialog(
                                s,
                                &k_save,
                                Some(doc_id),
                                tx,
                            );
                        })
                        .build(&kit)
                        .key("disk-conflict-save-as"),
                )
                .child(
                    Button::new(tr("shell.hide_conflict_notice"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut WorkbenchState| {
                            crate::workbench_host::hide_conflict_banner(s, &k_hide, doc_id);
                        })
                        .build(&kit)
                        .key("disk-conflict-hide"),
                ),
        )
}

/// Builds the Backup & Sync Settings card dynamically when the official
/// `backup_sync` plugin is enabled in the settings draft.
fn build_backup_settings_card(
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> Option<El> {
    let window = window_view.window;
    if !window
        .settings_panel
        .draft()
        .plugins
        .enabled(plugin_ids::BACKUP_SYNC)
    {
        return None;
    }
    let k_sync = window_key.to_owned();
    Some(crate::sync_panel::settings_card_view::<WorkbenchState>(
        &window.sub.sync_panel,
        theme,
        move |s| {
            &mut s
                .windows
                .get_mut(&k_sync)
                .unwrap_or_else(|| unreachable!("window exists"))
                .sub
                .sync_panel
        },
    ))
}

/// Renders the workspace-top Crash Recovery banner listing any unreviewed drafts
/// preserved from an earlier session, with Compare, Restore, and Discard actions.
pub(crate) fn recovery_banner_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let drafts = window_view
        .window
        .sub
        .recovery
        .drafts_for_workspace(state.workspace.root());
    if drafts.is_empty() {
        return el().key("crash-recovery-banner-empty");
    }
    let kit = theme.kit();
    let rows = col()
        .key("crash-recovery-banner")
        .role("region")
        .label(tr("status.notice_kind_recovery"))
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.08 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.accent.alpha(0.30))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(icon(&glyphs::INFO, 14.0).color(theme.accent))
                .child(
                    text(tr("shell.recovery_notice"))
                        .font(theme.detail)
                        .color(theme.ink),
                ),
        );

    let mut draft_list = col()
        .w_full()
        .min_w(0.0)
        .max_h(168.0)
        .gap(6.0)
        .scroll(rune::ScrollSpec::default());

    for (idx, draft) in drafts.into_iter().enumerate() {
        let rel = draft.path.as_str().to_owned();
        let meta = crate::i18n::text(
            "recovery.draft_metadata",
            &[
                ("updated".to_owned(), draft.updated_at_ms.to_string()),
                ("base_bytes".to_owned(), draft.base.len.to_string()),
                (
                    "checksum".to_owned(),
                    format!("{:016x}", draft.base.checksum),
                ),
                ("bytes".to_owned(), draft.content.len().to_string()),
            ],
            &format!("{} bytes", draft.content.len()),
        );
        let k_cmp = window_key.to_owned();
        let k_res = window_key.to_owned();
        let k_dis = window_key.to_owned();
        let rel_cmp = rel.clone();
        let rel_res = rel.clone();
        let draft_dis = draft.clone();

        draft_list = draft_list.child(
            row()
                .key(format!("recovery-draft-row-{idx}"))
                .w_full()
                .gap(10.0)
                .items_center()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(rel).font(theme.ui).color(theme.ink).truncate())
                        .child(text(meta).font(theme.detail).color(theme.muted).truncate()),
                )
                .child(
                    row()
                        .shrink()
                        .gap(6.0)
                        .items_center()
                        .child(
                            Button::new(tr("save_state.compare_versions"))
                                .variant(ButtonVariant::Outline)
                                .on_press(move |s: &mut WorkbenchState| {
                                    crate::workbench_host::compare_recovery_draft(
                                        s, &k_cmp, &rel_cmp,
                                    );
                                })
                                .build(&kit)
                                .key(format!("recovery-compare-{idx}")),
                        )
                        .child(
                            Button::new(tr("shell.restore"))
                                .variant(ButtonVariant::Submit)
                                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                    crate::workbench_host::restore_recovery_draft(
                                        s, &k_res, &rel_res, tx,
                                    );
                                })
                                .build(&kit)
                                .key(format!("recovery-restore-{idx}")),
                        )
                        .child(
                            Button::new(tr("shell.discard"))
                                .variant(ButtonVariant::Ghost)
                                .on_press(move |s: &mut WorkbenchState| {
                                    crate::workbench_host::request_discard_recovery_draft(
                                        s,
                                        &k_dis,
                                        draft_dis.clone(),
                                    );
                                })
                                .build(&kit)
                                .key(format!("recovery-discard-{idx}")),
                        ),
                ),
        );
    }

    rows.child(draft_list)
}

fn mount_location_siblings_popover(
    popover: &crate::workbench_host::LocationSiblingPopover,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let k_close = window_key.to_owned();
    let k_gallery = window_key.to_owned();
    let dir_gallery = popover.dir.clone();

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5));

    let mut left_head = row().grow(1.0).min_w(0.0).gap(6.0).items_center();
    if !popover.dir.is_empty() {
        let parent_dir = popover
            .dir
            .rsplit_once('/')
            .map_or_else(String::new, |(p, _)| p.to_owned());
        let k_up = window_key.to_owned();
        left_head = left_head.child(
            row()
                .key("location-siblings-up")
                .role("button")
                .label(tr("files.nav_up"))
                .focusable(true)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut WorkbenchState| {
                    crate::workbench_host::open_location_siblings_popover(
                        s,
                        &k_up,
                        &parent_dir,
                        None,
                    );
                })
                .child(
                    text("←")
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );
    }
    left_head = left_head.child(
        text(&popover.heading)
            .font(TextStyle::new(12.5, 600.0).lh(16.0))
            .color(theme.ink)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );

    header = header.child(left_head).child(
        row()
            .key("location-siblings-browse-gallery")
            .role("button")
            .label(tr("shell.location_browse_folder"))
            .focusable(true)
            .px(7.0)
            .py(3.0)
            .radius(5.0)
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(theme.hover)
            .hover_fill(theme.active_tab)
            .on_press(move |s: &mut WorkbenchState| {
                if let Some(w) = s.windows.get_mut(&k_gallery) {
                    w.sub.location_siblings = None;
                }
                crate::workbench_host::open_folder_browser(s, &k_gallery, Some(&dir_gallery));
            })
            .child(
                text(tr("shell.location_browse_folder"))
                    .font(TextStyle::new(11.0, 500.0).lh(14.0))
                    .color(theme.muted)
                    .a11y_hidden(),
            ),
    );

    let mut list = col()
        .key("location-siblings-list")
        .w_full()
        .min_w(0.0)
        .max_h(320.0)
        .px(6.0)
        .py(6.0)
        .pr(14.0)
        .gap(2.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });

    if popover.entries.is_empty() {
        list = list.child(
            text(tr("shell.location_siblings_empty"))
                .font(theme.detail)
                .color(theme.muted)
                .px(8.0)
                .py(10.0)
                .wrap_anywhere(),
        );
    } else {
        for (idx, entry) in popover.entries.iter().enumerate() {
            let is_current = !entry.is_dir && entry.rel_path == popover.active_rel;
            let is_selected = idx == popover.selected;
            let k_pick = window_key.to_owned();
            let rel = entry.rel_path.clone();
            let is_dir = entry.is_dir;
            let display = entry
                .title
                .as_deref()
                .filter(|t| !t.is_empty())
                .unwrap_or(&entry.name);
            let show_caption = entry.title.as_deref().is_some_and(|t| {
                let stem = std::path::Path::new(&entry.name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&entry.name);
                !t.eq_ignore_ascii_case(stem)
            });

            let label_col = if show_caption {
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(display).font(theme.detail).color(theme.ink).truncate())
                    .child(
                        text(&entry.name)
                            .font(TextStyle::new(10.5, 400.0).lh(13.0))
                            .color(theme.muted)
                            .truncate(),
                    )
            } else {
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(display).font(theme.detail).color(theme.ink).truncate())
            };

            list = list.child(
                row()
                    .key(format!("location-sibling-{idx}"))
                    .role("option")
                    .label(display.to_owned())
                    .focusable(true)
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .items_center()
                    .radius(6.0)
                    .cursor(Cursor::Pointer)
                    .fill(if is_selected {
                        theme.active_tab
                    } else if is_current {
                        theme.hover
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover_fill(theme.hover)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        if is_dir {
                            crate::workbench_host::open_location_siblings_popover(
                                s, &k_pick, &rel, None,
                            );
                        } else {
                            if let Some(w) = s.windows.get_mut(&k_pick) {
                                w.sub.location_siblings = None;
                            }
                            let _ = crate::workbench_host::open_workspace_path_interactive(
                                s, &k_pick, &rel, false, tx,
                            );
                        }
                    })
                    .child(
                        icon(
                            if is_dir {
                                &glyphs::FOLDER
                            } else {
                                &glyphs::FILE_TEXT
                            },
                            13.0,
                        )
                        .color(if is_current {
                            theme.accent
                        } else {
                            theme.muted
                        })
                        .shrink_by(0.0)
                        .a11y_hidden(),
                    )
                    .child(label_col)
                    .child(
                        text(if is_dir {
                            "›"
                        } else if is_current {
                            "✓"
                        } else {
                            ""
                        })
                        .font(theme.detail)
                        .color(if is_current {
                            theme.accent
                        } else {
                            theme.muted
                        })
                        .shrink_by(0.0)
                        .a11y_hidden(),
                    ),
            );
        }
    }

    let card = crate::theme::frosted_surface(
        col()
            .key("location-sibling-popover")
            .role("dialog")
            .label(popover.heading.clone())
            .w(320.0)
            .max_w(360.0)
            .clip_rounded(10.0)
            .on_press_tx(|_s: &mut WorkbenchState, tx| {
                tx.live_only();
            })
            .child(header)
            .child(
                rune_kit::scroll_bar(
                    &theme.kit(),
                    "location-siblings-list",
                    "location-siblings-scrollbar",
                    list,
                )
                .w_full()
                .max_h(320.0),
            ),
        theme,
        10.0,
    )
    .anchored_fit(
        &popover.anchor_key,
        rune::Side::Bottom,
        rune::Align::Start,
        4.0,
    )
    .anchored_margin(8.0);

    overlays.push(
        col()
            .key("location-sibling-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .on_press(move |s: &mut WorkbenchState| {
                if let Some(w) = s.windows.get_mut(&k_close) {
                    w.sub.location_siblings = None;
                }
            }),
    );
    overlays.push(card);
}

fn move_to_workspace_modal_view(
    state: &WorkbenchState,
    window: &crate::state::WindowState,
    modal: &crate::workbench_host::MoveToWorkspaceModal,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let current_root = state.workspace.root().to_path_buf();
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    for p in window.sub.session_persistence.pinned_workspaces() {
        if window.sub.cached_path_exists(p) && *p != current_root && !candidates.contains(p) {
            candidates.push(p.clone());
        }
    }
    for entry in window.sub.session_persistence.app_state.recent_workspaces() {
        if window.sub.cached_path_exists(&entry.path)
            && entry.path != current_root
            && !candidates.contains(&entry.path)
        {
            candidates.push(entry.path.clone());
        }
    }
    if let Some(sel) = &modal.target_workspace
        && !candidates.contains(sel)
    {
        candidates.insert(0, sel.clone());
    }

    let mut ws_list = col().w_full().gap(4.0);
    for (idx, path) in candidates.iter().take(6).enumerate() {
        let selected = modal.target_workspace.as_ref() == Some(path);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| path.display().to_string(), str::to_owned);
        let parent_str = path
            .parent()
            .map_or_else(String::new, |p| p.display().to_string());
        let k_sel = window_key.to_owned();
        let chosen = path.clone();
        ws_list = ws_list.child(
            row()
                .key(format!("move-ws-choice-{idx}"))
                .role("button")
                .label(name.clone())
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .items_center()
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.accent.alpha(0.14)
                } else {
                    theme.raised
                })
                .hover(theme.hover)
                .on_press(move |s: &mut WorkbenchState| {
                    if let Some(w) = s.windows.get_mut(&k_sel)
                        && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
                    {
                        m.target_workspace = Some(chosen.clone());
                        m.error = None;
                    }
                })
                .child(icon(&glyphs::FOLDER, 14.0).color(if selected {
                    theme.accent
                } else {
                    theme.muted
                }))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(name).font(theme.detail).color(theme.ink).truncate())
                        .child(
                            text(parent_str)
                                .font(TextStyle::new(11.0, 400.0).lh(14.0))
                                .color(theme.muted)
                                .truncate(),
                        ),
                ),
        );
    }

    let k_browse = window_key.to_owned();
    let browse_btn = Button::new(tr("shell.move_modal_choose_workspace"))
        .variant(ButtonVariant::Outline)
        .control_size(rune_kit::ControlSize::Small)
        .on_press_tx(move |_s: &mut WorkbenchState, tx| {
            let win = k_browse.clone();
            let options = rune::FileDialogOptions {
                title: tr("shell.move_modal_target_workspace"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(options, move |host: &mut WorkbenchState, res, _tx| {
                if let Ok(Some(folder)) = res
                    && let Some(w) = host.windows.get_mut(&win)
                    && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
                {
                    m.target_workspace = Some(folder);
                    m.error = None;
                }
            });
        })
        .build(&kit)
        .key("move-ws-browse");

    let k_sub_edit = window_key.to_owned();
    let subfolder_input = rune::text_input(&modal.subfolder, theme.ui)
        .key("move-ws-subfolder")
        .role("textbox")
        .label(tr("shell.move_modal_subfolder"))
        .placeholder(tr("shell.move_modal_subfolder_placeholder"), theme.muted)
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
                .get_mut(&k_sub_edit)
                .unwrap_or_else(|| unreachable!("window exists"))
                .sub
                .move_to_workspace_modal
                .as_mut()
                .unwrap_or_else(|| unreachable!("modal exists"))
                .subfolder
        });

    let k_name_edit = window_key.to_owned();
    let k_name_submit = window_key.to_owned();
    let filename_input = rune::text_input(&modal.filename, theme.ui)
        .key("move-ws-filename")
        .role("textbox")
        .label(tr("shell.move_modal_filename"))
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
                .get_mut(&k_name_edit)
                .unwrap_or_else(|| unreachable!("window exists"))
                .sub
                .move_to_workspace_modal
                .as_mut()
                .unwrap_or_else(|| unreachable!("modal exists"))
                .filename
        })
        .on_submit(move |s: &mut WorkbenchState, tx| {
            crate::workbench_host::confirm_move_to_workspace(s, &k_name_submit, tx);
        });

    let k_open_toggle = window_key.to_owned();
    let open_target = modal.open_target;
    let open_switch = crate::theme::pica_switch(
        open_target,
        tr("shell.move_modal_open_target"),
        false,
        false,
        theme,
        move |s: &mut WorkbenchState| {
            if let Some(w) = s.windows.get_mut(&k_open_toggle)
                && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
            {
                m.open_target = !m.open_target;
            }
        },
    )
    .key("move-ws-open-target");

    let k_cancel = window_key.to_owned();
    let k_confirm = window_key.to_owned();
    let k_backdrop = window_key.to_owned();

    let mut card = col()
        .key("move-to-workspace-modal")
        .role("dialog")
        .label(tr("shell.move_modal_title"))
        .w_full()
        .max_w(480.0)
        .padding(22.0)
        .gap(14.0)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme.paper)
        .border(1.0, theme.rule.alpha(0.6))
        .shadow(
            10.0,
            28.0,
            Color::BLACK.alpha(if theme.dark { 0.42 } else { 0.16 }),
        )
        .on_press_tx(|_s: &mut WorkbenchState, tx| {
            tx.live_only();
        })
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("shell.move_modal_title"))
                        .font(TextStyle::new(16.0, 620.0).lh(22.0))
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(tr("shell.move_modal_subtitle"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(tr("shell.move_modal_target_workspace"))
                                .font(theme.detail)
                                .color(theme.ink),
                        )
                        .child(browse_btn),
                )
                .child(ws_list),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("shell.move_modal_subfolder"))
                        .font(theme.detail)
                        .color(theme.ink),
                )
                .child(subfolder_input),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("shell.move_modal_filename"))
                        .font(theme.detail)
                        .color(theme.ink),
                )
                .child(filename_input),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(
                    text(tr("shell.move_modal_open_target"))
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(open_switch),
        );

    if let Some(err) = &modal.error {
        card = card.child(
            text(err)
                .key("move-ws-error")
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }

    card = card.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .pt(4.0)
            .child(
                Button::new(tr("files.cancel"))
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut WorkbenchState| {
                        if let Some(w) = s.windows.get_mut(&k_cancel) {
                            w.sub.move_to_workspace_modal = None;
                        }
                    })
                    .build(&kit)
                    .key("move-ws-cancel"),
            )
            .child(
                Button::new(tr("shell.move_modal_confirm"))
                    .variant(ButtonVariant::Submit)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        crate::workbench_host::confirm_move_to_workspace(s, &k_confirm, tx);
                    })
                    .build(&kit)
                    .key("move-ws-confirm"),
            ),
    );

    col()
        .key("move-to-workspace-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .px(24.0)
        .fill(Color::BLACK.alpha(if theme.dark { 0.56 } else { 0.34 }))
        .on_press(move |s: &mut WorkbenchState| {
            if let Some(w) = s.windows.get_mut(&k_backdrop) {
                w.sub.move_to_workspace_modal = None;
            }
        })
        .child(card)
}

/// Renders the calm, dismissible workspace banner when scattered images, audio,
/// or video are referenced outside `.pica-assets/`, offering one-click
/// consolidation into the unified media vault (hidden inside Settings to keep
/// a single information point).
pub(crate) fn scattered_media_banner_view(
    window_view: &WindowView<'_>,
    window_key: &str,
    active_surface: &ActiveSurface,
    theme: WorkbenchTheme,
) -> El {
    if !window_view.window.sub.session_mode.is_workspace()
        || *active_surface == ActiveSurface::Settings
        || window_view.window.sub.scattered_media_banner_dismissed
    {
        return el().key("scattered-media-banner-empty");
    }
    let Some(plan) = window_view
        .window
        .sub
        .workspace_stats
        .latest()
        .and_then(|s| s.scattered_media.as_ref())
        .filter(|p| p.has_cleanup_work())
    else {
        return el().key("scattered-media-banner-empty");
    };

    let kit = theme.kit();
    let running = window_view.window.sub.workspace_stats.is_collect_running();
    let progress = window_view.window.sub.workspace_stats.collect_progress();
    let summary = if plan.total_files == 0 && !plan.legacy_asset_dirs.is_empty() {
        let sample = plan
            .legacy_asset_dirs
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        crate::i18n::text(
            "media_vault.scattered_banner_legacy_dirs",
            &[
                ("dirs".to_owned(), plan.legacy_asset_dirs.len().to_string()),
                ("sample".to_owned(), sample.clone()),
            ],
            &format!(
                "{} leftover media folders ({sample}) can be cleaned up now that media is consolidated.",
                plan.legacy_asset_dirs.len(),
            ),
        )
    } else {
        crate::i18n::text(
            "media_vault.scattered_banner_text",
            &[
                ("files".to_owned(), plan.total_files.to_string()),
                (
                    "size".to_owned(),
                    crate::usage_stats::format_bytes(plan.total_bytes),
                ),
                ("notes".to_owned(), plan.affected_notes.len().to_string()),
            ],
            &format!(
                "{} scattered media files ({}) referenced in {} notes can be consolidated into .pica-assets/",
                plan.total_files,
                crate::usage_stats::format_bytes(plan.total_bytes),
                plan.affected_notes.len(),
            ),
        )
    };
    let collect_label = if running {
        tr("media_vault.collect_running")
    } else {
        tr("media_vault.scattered_banner_collect")
    };

    let k_collect = window_key.to_owned();
    let k_details = window_key.to_owned();
    let k_dismiss = window_key.to_owned();

    let mut container = col()
        .key("scattered-media-banner")
        .role("region")
        .label(tr("media_vault.collect_title"))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(7.0)
        .gap(6.0)
        .fill(theme.sunken)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .items_center()
                .justify_between()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(icon(&glyphs::FILE_IMAGE, 14.0).color(theme.accent))
                        .child(
                            text(summary)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(theme.detail)
                                .color(theme.ink)
                                .wrap_anywhere(),
                        ),
                )
                .child(
                    row()
                        .shrink_by(0.0)
                        .gap(6.0)
                        .items_center()
                        .child(
                            Button::new(collect_label)
                                .variant(ButtonVariant::Submit)
                                .control_size(rune_kit::ControlSize::Small)
                                .disabled(running)
                                .on_press(move |s: &mut WorkbenchState| {
                                    crate::workbench_host::start_media_collection(
                                        s,
                                        &k_collect,
                                        pica_workspace::CollectDisposition::TrashOriginals,
                                    );
                                })
                                .build(&kit)
                                .key("scattered-media-collect-btn"),
                        )
                        .child(
                            Button::new(tr("media_vault.scattered_banner_details"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                    crate::workbench_host::open_statistics_section(
                                        s, &k_details, tx,
                                    );
                                })
                                .build(&kit)
                                .key("scattered-media-details-btn"),
                        )
                        .child(
                            Button::new(tr("media_vault.scattered_banner_dismiss"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press(move |s: &mut WorkbenchState| {
                                    if let Some(w) = s.windows.get_mut(&k_dismiss) {
                                        w.sub.scattered_media_banner_dismissed = true;
                                    }
                                })
                                .build(&kit)
                                .key("scattered-media-dismiss-btn"),
                        ),
                ),
        );
    if let Some(p) = progress {
        container = container.child(crate::usage_stats::collect_progress_bar(p, theme));
    }
    container
}

fn menu_row_item(
    key: &'static str,
    label: String,
    disabled: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut WorkbenchState, &mut Tx) + 'static,
) -> El {
    let mut item = row()
        .key(key)
        .role("menuitem")
        .label(label.clone())
        .w_full()
        .h(28.0)
        .px(10.0)
        .items_center()
        .radius(5.0)
        .child(
            text(label)
                .font(theme.detail)
                .color(if disabled {
                    theme.muted.alpha(0.55)
                } else {
                    theme.ink
                })
                .truncate(),
        );
    if !disabled {
        item = item
            .focusable(true)
            .hover(theme.hover)
            .on_press_tx(on_press);
    }
    item
}

fn mount_tab_context_menu_overlay(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    ctx: &crate::workbench_host::TabContextMenuState,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let slot = ctx.slot;
    let tab = &ctx.tab;
    let pane = window.sub.dock.panes.get(&slot);
    let is_preview = pane.is_some_and(|p| p.is_preview(tab));
    let others = pane.map_or_else(Vec::new, |p| p.tabs_other_than(tab));
    let right_tabs = pane.map_or_else(Vec::new, |p| p.tabs_to_right_of(tab));
    let all_tabs = pane.map_or_else(Vec::new, crate::dock::DockPane::all_tabs);
    let can_reopen = !window.sub.dock.closed.is_empty();
    let can_split = window.sub.dock.can_split() && !tab.is_singleton();
    let export_enabled = window
        .settings_panel
        .applied_settings()
        .plugins
        .enabled(plugin_ids::DOCUMENT_EXPORT);

    let file_rel: Option<String> = match tab {
        crate::dock::PaneTab::Document(id) => state
            .workspace
            .document_path(*id)
            .map(|p| p.as_str().to_owned()),
        crate::dock::PaneTab::Pdf(p) | crate::dock::PaneTab::Resource(p) => {
            Some(p.as_str().to_owned())
        }
        _ => None,
    };
    let abs_path: Option<std::path::PathBuf> = match tab {
        crate::dock::PaneTab::Document(id) => state
            .workspace
            .document_path(*id)
            .map(|p| state.workspace.absolute(p)),
        crate::dock::PaneTab::Pdf(p) | crate::dock::PaneTab::Resource(p) => {
            Some(state.workspace.absolute(p))
        }
        _ => None,
    };
    let md_doc_id = match tab {
        crate::dock::PaneTab::Document(id)
            if state
                .workspace
                .document_path(*id)
                .is_some_and(pica_workspace::WorkspacePath::is_markdown) =>
        {
            Some(*id)
        }
        _ => None,
    };

    let mut panel = col()
        .key("tab-context-menu")
        .role("menu")
        .w(210.0)
        .padding(4.0)
        .gap(2.0)
        .radius(8.0)
        .fill(theme.raised)
        .border(1.0, theme.rule)
        .shadow(6.0, 20.0, Color::BLACK.alpha(0.24));

    if is_preview {
        let k = window_key.to_owned();
        let t = tab.clone();
        panel = panel.child(menu_row_item(
            "tab-ctx-keep-open",
            tr("tabs.keep_open"),
            false,
            theme,
            move |s, _| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                crate::workbench_host::keep_preview_tab(s, &k, slot, &t);
            },
        ));
    }

    {
        let k = window_key.to_owned();
        let t = tab.clone();
        panel = panel.child(menu_row_item(
            "tab-ctx-close",
            tr("tabs.close"),
            false,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                crate::workbench_host::close_pane_tab_guarded(s, &k, slot, &t, tx);
            },
        ));
    }
    {
        let k = window_key.to_owned();
        let disabled = others.is_empty();
        panel = panel.child(menu_row_item(
            "tab-ctx-close-others",
            tr("tabs.close_others"),
            disabled,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                crate::workbench_host::close_many_tabs_guarded(s, &k, slot, others.clone(), tx);
            },
        ));
    }
    {
        let k = window_key.to_owned();
        let disabled = right_tabs.is_empty();
        panel = panel.child(menu_row_item(
            "tab-ctx-close-right",
            tr("tabs.close_right"),
            disabled,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                crate::workbench_host::close_many_tabs_guarded(s, &k, slot, right_tabs.clone(), tx);
            },
        ));
    }
    {
        let k = window_key.to_owned();
        let disabled = all_tabs.is_empty();
        panel = panel.child(menu_row_item(
            "tab-ctx-close-all",
            tr("tabs.close_all"),
            disabled,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                crate::workbench_host::close_many_tabs_guarded(s, &k, slot, all_tabs.clone(), tx);
            },
        ));
    }

    panel = panel.child(el().w_full().h(1.0).my(2.0).fill(theme.rule));

    {
        let k = window_key.to_owned();
        panel = panel.child(menu_row_item(
            "tab-ctx-reopen-closed",
            tr("tabs.reopen_closed"),
            !can_reopen,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                crate::workbench_host::dispatch_command_effect(
                    s,
                    &k,
                    crate::commands::CommandEffect::ReopenClosedTab,
                    tx,
                );
            },
        ));
    }
    if can_split {
        let k = window_key.to_owned();
        let t = tab.clone();
        panel = panel.child(menu_row_item(
            "tab-ctx-split-right",
            tr("menu.split_right"),
            false,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                let _ = crate::workbench_host::move_or_split_tab(
                    s,
                    &k,
                    slot,
                    t.clone(),
                    slot,
                    Some(rune_kit::DockEdge::Right),
                    tx,
                );
            },
        ));
    }

    if let Some(rel) = file_rel {
        panel = panel.child(el().w_full().h(1.0).my(2.0).fill(theme.rule));
        let k = window_key.to_owned();
        panel = panel.child(menu_row_item(
            "tab-ctx-copy-path",
            tr("tabs.copy_path"),
            false,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                tx.copy(rel.clone());
            },
        ));
    }
    if let Some(abs) = abs_path {
        let k = window_key.to_owned();
        panel = panel.child(menu_row_item(
            "tab-ctx-reveal",
            tr("files.show_in_file_manager"),
            false,
            theme,
            move |s, tx| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                let _ = tx.reveal_path(&abs);
            },
        ));
    }
    if export_enabled && let Some(doc_id) = md_doc_id {
        let k = window_key.to_owned();
        panel = panel.child(menu_row_item(
            "tab-ctx-export",
            tr("menu.export"),
            false,
            theme,
            move |s, _| {
                crate::workbench_host::close_tab_context_menu(s, &k);
                crate::workbench_host::open_export_for_document(s, &k, doc_id);
            },
        ));
    }

    let viewport_h = window.last_window_size.map_or(760.0, |sz| sz[1]);
    let max_y = (viewport_h - 290.0).max(40.0);
    let x = ctx.pos[0].clamp(8.0, (window.sub.viewport_width - 220.0).max(8.0));
    let y = ctx.pos[1].clamp(40.0, max_y);
    let k_bg = window_key.to_owned();
    overlays.push(
        col()
            .key("tab-context-menu-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .items_start()
            .justify_start()
            .pl(x)
            .pt(y)
            .on_press(move |s: &mut WorkbenchState| {
                crate::workbench_host::close_tab_context_menu(s, &k_bg);
            })
            .child(panel),
    );
}

fn mount_tab_overflow_overlay(
    window_view: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let Some(pane) = window.sub.dock.panes.get(&slot) else {
        return;
    };
    let active_tab = pane.active_tab();
    let anchor_key = if window.sub.dock.pane_count() > 1 {
        format!("{}-tab-overflow", slot.key())
    } else {
        "tab-overflow-btn".to_owned()
    };
    let mut rows = col()
        .w_full()
        .min_w(0.0)
        .max_h(320.0)
        .padding(4.0)
        .pr(10.0)
        .gap(2.0)
        .scroll(rune::ScrollSpec::default());

    for (idx, (_h, tab)) in pane.ordered_tabs().into_iter().enumerate() {
        let is_active = active_tab == Some(tab);
        let title = pane_tab_title(window_view, tab);
        let dirty = matches!(tab, crate::dock::PaneTab::Document(id) if window_view.document_is_dirty(*id).unwrap_or(false));
        let k = window_key.to_owned();
        let tab_pick = tab.clone();
        let mut item = row()
            .key(format!("tab-overflow-item-{idx}"))
            .role("menuitem")
            .label(title.clone())
            .focusable(true)
            .w_full()
            .h(28.0)
            .px(10.0)
            .gap(6.0)
            .items_center()
            .justify_between()
            .radius(5.0)
            .fill(if is_active {
                theme.active_tab
            } else {
                Color::TRANSPARENT
            })
            .hover(theme.hover)
            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                if let Some(w) = s.windows.get_mut(&k) {
                    w.sub.tab_overflow_open = None;
                }
                crate::workbench_host::activate_pane_tab(s, &k, slot, &tab_pick, tx);
            })
            .child(
                text(title)
                    .font(if pane.is_preview(tab) {
                        theme.detail.italic()
                    } else {
                        theme.detail
                    })
                    .color(if is_active { theme.ink } else { theme.muted })
                    .truncate(),
            );
        if dirty {
            item = item.child(
                el().size(5.0, 5.0)
                    .shrink_by(0.0)
                    .radius(3.0)
                    .fill(theme.accent),
            );
        }
        rows = rows.child(item);
    }

    let list = crate::theme::frosted_surface(
        col()
            .key("tab-overflow-menu")
            .role("menu")
            .label(tr("shell.tab_overflow"))
            .w(240.0)
            .clip_rounded(8.0)
            .child(
                rune_kit::scroll_bar(
                    &theme.kit(),
                    "tab-overflow-scroll",
                    "tab-overflow-scrollbar",
                    rows,
                )
                .w_full()
                .max_h(320.0),
            ),
        theme,
        8.0,
    )
    .anchored_fit(anchor_key, rune::Side::Bottom, rune::Align::End, 4.0)
    .anchored_margin(8.0);

    let k_bg = window_key.to_owned();
    overlays.push(
        row()
            .key("tab-overflow-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(move |s: &mut WorkbenchState| {
                if let Some(w) = s.windows.get_mut(&k_bg) {
                    w.sub.tab_overflow_open = None;
                }
            }),
    );
    overlays.push(list);
}
