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
    Color, Cursor, Cx, Edge, El, Icon, Spring, SpringPair, Transition, Tx, col, el, icon, row,
    spacer, text,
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
use crate::state::{WinKey, WindowHost as _, WindowView, WorkbenchRead, WorkbenchState};
use crate::status_chrome::{
    ActiveTargetStatus, PdfStatusInfo, PdfZoomDisplay, StatusBarProps, status_bar_view,
};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{button_base, icon_button, icon_button_tx, labeled_input};
#[cfg(not(target_os = "macos"))]
use crate::workbench_host::dispatch_menu_command;
use crate::workbench_host::{
    ActiveSurface, DocFlashKind, SidebarTab, dismiss_doc_flash, dispatch_artifact_command,
    dispatch_comparison_resolution, dispatch_feishu_action, dispatch_files_action,
    dispatch_folder_action, dispatch_inbox_action, dispatch_location_action, dispatch_pdf_action,
    dispatch_problems_command, dispatch_quick_open_action, dispatch_resource_action,
    dispatch_result_action, dispatch_review_command, dispatch_status_action,
    format_active_document_with_feedback, select_sidebar_tab,
};

mod dock_view;
mod modals;
mod overlays;

pub(crate) use self::{dock_view::*, modals::*, overlays::*};

pub(crate) const ACTIVITY_FILES_KEY: &str = "activity-files";
pub(crate) const ACTIVITY_SEARCH_KEY: &str = "activity-search";
pub(crate) const ACTIVITY_PUBLISH_KEY: &str = "activity-publish";
pub(crate) const ACTIVITY_ARTIFACTS_KEY: &str = "activity-artifacts";
pub(crate) const ACTIVITY_STYLE_STUDIO_KEY: &str = "activity-style-studio";
pub(crate) const ACTIVITY_SETTINGS_KEY: &str = "activity-settings";

static ICON_STYLE_STUDIO: Icon = Icon {
    name: "pica-act-style-studio",
    view: 16.0,
    body: r#"<path d="M3 4.5H13M3 8H13M3 11.5H13" stroke="currentColor" stroke-linecap="round"/><circle cx="6" cy="4.5" r="1.5" fill="currentColor"/><circle cx="10.5" cy="8" r="1.5" fill="currentColor"/><circle cx="7" cy="11.5" r="1.5" fill="currentColor"/>"#,
};

static ICON_FILES: Icon = Icon {
    name: "pica-act-files",
    view: 16.0,
    body: r#"<path d="M2.5 3.5H6.5L8 5H13.5V12.5H2.5V3.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};
pub(crate) static ICON_SEARCH: Icon = Icon {
    name: "pica-act-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.2" stroke="currentColor"/><path d="M10.2 10.2L13.5 13.5" stroke="currentColor" stroke-linecap="round"/>"#,
};
static ICON_PUBLISH: Icon = Icon {
    name: "pica-act-publish",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor"/><path d="M2.5 8H13.5M8 2.5C9.7 4.2 9.7 11.8 8 13.5M8 2.5C6.3 4.2 6.3 11.8 8 13.5" stroke="currentColor"/>"#,
};
static ICON_ARTIFACTS: Icon = Icon {
    name: "pica-act-artifacts",
    view: 16.0,
    body: r#"<path d="M8 2.5L13.5 5.5L8 8.5L2.5 5.5L8 2.5Z" stroke="currentColor" stroke-linejoin="round"/><path d="M2.5 8.5L8 11.5L13.5 8.5M2.5 11L8 14L13.5 11" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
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
        let is_read_only = active_doc
            .and_then(|id| {
                let pid = window.active_pane_id(id)?;
                state.workspace.document(id)?.pane(pid)
            })
            .is_some_and(|p| p.projection().is_read_only());
        let target = active_action_target(state, window_key);
        let snapshot = MenuSnapshot {
            open_menu: window.sub.open_menu.clone(),
            open_submenu: window.sub.open_submenu.clone(),
            plugins: applied.plugins.clone(),
            target,
            is_read_only,
            recents: window.sub.session_persistence.app_state.recents().to_vec(),
            can_undo,
            can_redo,
            can_go_back: window.sub.dock.history.has_previous(),
            can_go_forward: window.sub.dock.history.has_next(),
            has_closed_tab: !window.sub.dock.closed.is_empty(),
            can_split: window.sub.dock.can_split(),
            can_close_pane: window.sub.dock.pane_count() > 1,
            sidebar_visible: if window.sub.session_mode.is_quick_note() {
                !window.sub.inbox_sidebar_collapsed
            } else if window.sub.session_mode.is_workspace() {
                !window.sub.sidebar_collapsed
            } else {
                false
            },
            comments_visible: window.outline_inspector_open
                && window.right_inspector_tab == crate::state::RightInspectorTab::Comments,
            agent_read_only: applied.mcp.write_mode == pica_settings::McpWriteMode::ReadOnly,
        };
        let keybindings = window.settings_panel.keybindings();
        let kit = theme.kit();
        let wk = WinKey::new(window_key);
        let k_open = wk.clone();
        let k_sub = wk.clone();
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
                    s.with_window_mut(&k_open, |w| w.sub.open_menu = open);
                },
                move |s, sub| {
                    s.with_window_mut(&k_sub, |w| w.sub.open_submenu = sub);
                },
                wk.on_action_tx(dispatch_menu_command),
            ))
    }
}

/// Computes the current [`ActionTarget`] for menu & command palette gating.
pub(crate) fn active_action_target(state: &WorkbenchState, window_key: &str) -> ActionTarget {
    let Some(window) = state.windows.get(window_key) else {
        return ActionTarget::NoDocument;
    };
    if window.settings_panel.is_open() || window.syntax_studio.is_open() {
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
/// (Files, Search, Publish) plus account & settings at the bottom.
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
    let artifacts_open = effective_surface(window) == ActiveSurface::Artifacts;
    let has_publish = plugins.enabled(plugin_ids::SITE_PUBLISHING);

    let wk = WinKey::new(window_key);
    let top_sig = (
        state.app.locale.epoch(),
        theme.cache_signature(),
        collapsed,
        active_tab,
        window.search_open,
        has_publish,
        artifacts_open,
        window_key,
    );
    let top = rune::region_with(format!("activity-bar-top-{window_key}"), top_sig, || {
        let mut top = col().w_full().items_center().gap(4.0).pt(6.0);

        top = top.child(activity_btn(
            ACTIVITY_FILES_KEY,
            &ICON_FILES,
            tr("panels.files"),
            !collapsed && active_tab == SidebarTab::Files,
            theme,
            &wk,
            |s, key, tx| toggle_or_select_sidebar(s, key, SidebarTab::Files, tx),
        ));
        top = top.child(activity_btn(
            ACTIVITY_SEARCH_KEY,
            &ICON_SEARCH,
            tr("panels.search"),
            !collapsed && (active_tab == SidebarTab::Search || window.search_open),
            theme,
            &wk,
            |s, key, tx| toggle_or_select_sidebar(s, key, SidebarTab::Search, tx),
        ));

        if has_publish {
            top = top.child(el().w(16.0).h(1.0).my(4.0).fill(theme.rule.alpha(0.6)));
            top = top.child(activity_btn(
                ACTIVITY_PUBLISH_KEY,
                &ICON_PUBLISH,
                tr("publish_center.panel"),
                !collapsed && active_tab == SidebarTab::Publish,
                theme,
                &wk,
                |s, key, tx| toggle_or_select_sidebar(s, key, SidebarTab::Publish, tx),
            ));
        }
        top = top.child(activity_btn(
            ACTIVITY_ARTIFACTS_KEY,
            &ICON_ARTIFACTS,
            tr("artifacts.title"),
            artifacts_open,
            theme,
            &wk,
            |s, key, tx| {
                crate::workbench_host::dispatch_command_effect(
                    s,
                    key,
                    crate::commands::CommandEffect::OpenArtifacts,
                    tx,
                );
            },
        ));
        top
    });

    let mut bottom = col().w_full().items_center().gap(6.0).pb(8.0);
    if plugins.enabled(plugin_ids::GITHUB) {
        bottom = bottom.child(state.app.github.activity_button_view(
            theme,
            overlays,
            |s: &mut WorkbenchState| &mut s.app.github,
        ));
    }
    let studio_open = window.syntax_studio.is_open();
    bottom = bottom.child(activity_btn(
        ACTIVITY_STYLE_STUDIO_KEY,
        &ICON_STYLE_STUDIO,
        tr("syntax_studio.title"),
        studio_open,
        theme,
        &wk,
        |s, key, tx| {
            let currently_open = s
                .with_window(key, |w| w.syntax_studio.is_open())
                .unwrap_or(false);
            if currently_open {
                crate::workbench_host::dispatch_studio_action(
                    s,
                    key,
                    crate::syntax_studio::StudioHostAction::Close,
                    Some(tx),
                );
            } else {
                crate::workbench_host::open_syntax_studio(
                    s,
                    key,
                    crate::syntax_studio::StudioLaunchTarget::Default,
                    Some(tx),
                );
            }
        },
    ));
    bottom = bottom.child(activity_btn(
        ACTIVITY_SETTINGS_KEY,
        &ICON_SETTINGS,
        tr("settings.title"),
        settings_open,
        theme,
        &wk,
        |s, key, tx| {
            let currently_open = s
                .with_window(key, |w| w.settings_panel.is_open())
                .unwrap_or(false);
            if currently_open {
                s.with_window_mut(key, |w| {
                    w.settings_panel.set_open(false);
                    w.sub.active_surface = ActiveSurface::Document;
                });
            } else {
                crate::workbench_host::dispatch_command_effect(
                    s,
                    key,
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
    wk: &WinKey,
    on_press: impl Fn(&mut WorkbenchState, &str, &mut Tx) + Clone + 'static,
) -> El {
    let btn = button_base(key, label.clone(), theme)
        .help(label)
        .checked(active)
        .size(32.0, 32.0)
        .center()
        .radius(6.0)
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .on_press(wk.on_tx(on_press))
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
    if window.syntax_studio.is_open() || (window.sub.sidebar_collapsed && !window.search_open) {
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

    let wk = WinKey::new(window_key);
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
            let k_read = wk.clone();
            let k_edit = wk.clone();
            let files_el = crate::files_panel::view::<WorkbenchState>(
                &window.sub.files_panel,
                files_cfg,
                overlays,
                move |s| s.windows.get(k_read.as_str()).map(|w| &w.sub.files_panel),
                move |s| {
                    let panel = &mut s
                        .windows
                        .get_mut(k_edit.as_str())
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .files_panel;
                    (panel, &mut s.workspace)
                },
                wk.on_action_tx(dispatch_files_action),
            );
            // Dedicated full-height Files panel — Outline lives cleanly in its own
            // resizable right-side Inspector rail.
            col()
                .key("navigation-section")
                .w_full()
                .h_full()
                .min_h(0.0)
                .child(files_el)
        }
        SidebarTab::Search => crate::view::search_section(window_view, cx, window_key),
        SidebarTab::Publish => window.sub.publish_sidebar.view::<WorkbenchState, _>(
            theme,
            overlays,
            wk.lens(|w| &mut w.sub.publish_sidebar),
        ),
    };

    let k_read = wk.clone();
    let k_live = wk.clone();
    let k_commit = wk.clone();
    let resize_handle = crate::ui_kit::resize_handle::<WorkbenchState>(
        "sidebar-resize-handle",
        "Resize sidebar",
        pica_settings::SIDEBAR_WIDTH_MIN,
        pica_settings::SIDEBAR_WIDTH_MAX,
        pica_settings::SIDEBAR_WIDTH_DEFAULT,
        1.0,
        theme,
        move |s| s.with_window(&k_read, |w| w.sub.sidebar_width),
        move |s, next| {
            s.with_window_mut(&k_live, |w| {
                if (w.sidebar_width_live.get() - next).abs() > 0.01 {
                    w.sidebar_width_live.set(next);
                }
            });
        },
        move |s, final_w| {
            s.with_window_mut(&k_commit, |w| {
                w.sub.sidebar_width = final_w;
                w.sidebar_width_live.set(final_w);
                w.settings_panel
                    .persist_layout(final_w, w.sub.sidebar_collapsed);
            });
        },
    );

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

/// Renders the lightweight resizable Quick Note Inbox sidebar column without
/// mounting full Workspace chrome or mutating Workbench layout preferences.
pub(crate) fn inbox_sidebar_view(
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    if window.syntax_studio.is_open() || window.sub.inbox_sidebar_collapsed {
        return el().key("inbox-sidebar-collapsed");
    }
    let width = window.sub.inbox_sidebar_width.clamp(
        crate::inbox_panel::INBOX_SIDEBAR_MIN_W,
        crate::inbox_panel::INBOX_SIDEBAR_MAX_W,
    );
    let active_dirty = window
        .active_document_id()
        .and_then(|id| window_view.document_is_dirty(id))
        .unwrap_or(false);
    let wk = WinKey::new(window_key);
    let k_panel = wk.clone();
    let k_dirty = wk.clone();
    let body = crate::inbox_panel::view::<WorkbenchState>(
        &window.sub.inbox_panel,
        active_dirty,
        theme,
        move |s| s.windows.get(k_panel.as_str()).map(|w| &w.sub.inbox_panel),
        move |s| {
            s.view(Some(k_dirty.as_str()))
                .and_then(|v| {
                    let id = v.window.active_document_id()?;
                    v.document_is_dirty(id)
                })
                .unwrap_or(false)
        },
        wk.on_action_tx(dispatch_inbox_action),
    );

    let k_read = wk.clone();
    let k_live = wk.clone();
    let k_commit = wk.clone();
    let resize_handle = crate::ui_kit::resize_handle::<WorkbenchState>(
        "inbox-resize-handle",
        "Resize inbox sidebar",
        crate::inbox_panel::INBOX_SIDEBAR_MIN_W,
        crate::inbox_panel::INBOX_SIDEBAR_MAX_W,
        crate::inbox_panel::INBOX_SIDEBAR_DEFAULT_W,
        1.0,
        theme,
        move |s| s.with_window(&k_read, |w| w.sub.inbox_sidebar_width),
        move |s, next| {
            s.with_window_mut(&k_live, |w| {
                if (w.inbox_width_live.get() - next).abs() > 0.01 {
                    w.inbox_width_live.set(next);
                }
            });
        },
        move |s, final_w| {
            s.with_window_mut(&k_commit, |w| {
                w.sub.inbox_sidebar_width = final_w;
                w.inbox_width_live.set(final_w);
            });
        },
    );

    row()
        .key("inbox-navigation-column")
        .w(width)
        .live_width(&window.inbox_width_live)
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
/// Minimum window width at which the right-side Comments inspector rail stays visible.
const COMMENTS_INSPECTOR_MIN_VIEWPORT: f32 = 640.0;
const OUTLINE_INSPECTOR_MIN_W: f32 = 176.0;
const OUTLINE_INSPECTOR_MAX_W: f32 = 380.0;
const OUTLINE_INSPECTOR_DEFAULT_W: f32 = 224.0;

/// Effective width occupied by the right-side inspector slot (`Outline | Comments`).
#[must_use]
pub(crate) fn right_inspector_width(window: &crate::state::WindowState) -> f32 {
    if !outline_inspector_visible(window) {
        return 0.0;
    }
    let max_w = if window.sub.viewport_width < OUTLINE_INSPECTOR_MIN_VIEWPORT {
        (window.sub.viewport_width * 0.36).max(OUTLINE_INSPECTOR_MIN_W)
    } else {
        OUTLINE_INSPECTOR_MAX_W
    };
    window
        .outline_inspector_width
        .clamp(OUTLINE_INSPECTOR_MIN_W, max_w)
}

/// Whether the right-side resizable inspector rail (`Outline | Comments`) is currently visible.
///
/// Automatically yields on narrow viewports, in Syntax Studio, or in multi-pane split mode.
#[must_use]
pub(crate) fn outline_inspector_visible(window: &crate::state::WindowState) -> bool {
    let min_vp = match window.right_inspector_tab {
        crate::state::RightInspectorTab::Outline => OUTLINE_INSPECTOR_MIN_VIEWPORT,
        crate::state::RightInspectorTab::Comments => COMMENTS_INSPECTOR_MIN_VIEWPORT,
        crate::state::RightInspectorTab::PluginPanel => OUTLINE_INSPECTOR_MIN_VIEWPORT,
    };
    window.outline_inspector_open
        && window.sub.viewport_width >= min_vp
        && window.sub.dock.pane_count() == 1
        && !window.settings_panel.is_open()
        && !window.syntax_studio.is_open()
        && matches!(effective_surface(window), ActiveSurface::Document)
        && window.pane.tabs().active().is_some()
}

/// Renders the collapsible, drag-resizable right inspector rail (`Outline | Comments`).
pub(crate) fn outline_inspector_view(
    host: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    let wk = WinKey::new(window_key);
    if !outline_inspector_visible(window) {
        return el().key("outline-inspector-collapsed");
    }
    let width = right_inspector_width(window);
    let is_narrow = window.sub.viewport_width < OUTLINE_INSPECTOR_MIN_VIEWPORT;
    let k_read = wk.clone();
    let k_live = wk.clone();
    let k_commit = wk.clone();
    let resize_handle = crate::ui_kit::resize_handle::<WorkbenchState>(
        "outline-resize-handle",
        "Resize outline panel",
        OUTLINE_INSPECTOR_MIN_W,
        OUTLINE_INSPECTOR_MAX_W,
        OUTLINE_INSPECTOR_DEFAULT_W,
        -1.0,
        theme,
        move |s| s.with_window(&k_read, |w| w.outline_inspector_width),
        move |s, next| {
            s.with_window_mut(&k_live, |w| {
                if (w.outline_width_live.get() - next).abs() > 0.01 {
                    w.outline_width_live.set(next);
                }
            });
        },
        move |s, final_w| {
            s.with_window_mut(&k_commit, |w| {
                w.outline_inspector_width = final_w;
                w.outline_width_live.set(final_w);
            });
        },
    );

    let active_tab = window.right_inspector_tab;
    let open_comments = window
        .sub
        .sidecar
        .active()
        .map_or(0, crate::sidecar_host::ActiveDocSidecar::open_comment_count);
    let comments_tab_label = if open_comments > 0 {
        format!("{} ({open_comments})", tr("panels.comments"))
    } else {
        tr("panels.comments")
    };
    let make_tab = |key: &'static str, label: String, tab: crate::state::RightInspectorTab| {
        let selected = active_tab == tab;
        let k_tab = wk.clone();
        row()
            .key(key)
            .role("tab")
            .label(label.clone())
            .a11y_selected(selected)
            .focusable(true)
            .grow(1.0)
            .min_w(0.0)
            .h(26.0)
            .px(6.0)
            .center()
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .fill(if selected {
                theme.paper
            } else {
                Color::TRANSPARENT
            })
            .hover(theme.hover)
            .focus_ring(1.5, 1.0, crate::theme::focus_color(theme))
            .on_press(move |s: &mut WorkbenchState| {
                s.with_window_mut(&k_tab, |w| {
                    w.right_inspector_tab = tab;
                    w.outline_inspector_open = true;
                    if tab == crate::state::RightInspectorTab::PluginPanel
                        && let Some(id) =
                            w.sub.external_plugins.active_panel_id().map(str::to_owned)
                    {
                        let _ = w.sub.external_plugins.ensure_booted(&id);
                    }
                });
            })
            .child(
                text(label)
                    .font(if selected {
                        theme.caption_strong
                    } else {
                        theme.caption
                    })
                    .color(if selected { theme.ink } else { theme.muted })
                    .truncate()
                    .shrink()
                    .a11y_hidden(),
            )
    };
    let show_plugins_tab = window.sub.external_plugins.has_panel_plugins()
        || active_tab == crate::state::RightInspectorTab::PluginPanel;
    let mut tab_bar = row()
        .key("inspector-tab-bar")
        .role("tablist")
        .w_full()
        .min_w(0.0)
        .px(4.0)
        .py(4.0)
        .gap(4.0)
        .items_center()
        .fill(theme.sunken)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.6))
        .child(make_tab(
            "inspector-tab-outline",
            tr("panels.outline"),
            crate::state::RightInspectorTab::Outline,
        ))
        .child(make_tab(
            "inspector-tab-comments",
            comments_tab_label,
            crate::state::RightInspectorTab::Comments,
        ));
    if show_plugins_tab {
        tab_bar = tab_bar.child(make_tab(
            "inspector-tab-plugins",
            tr("plugins_runtime.panel_tab"),
            crate::state::RightInspectorTab::PluginPanel,
        ));
    }

    let body = match active_tab {
        crate::state::RightInspectorTab::Outline => {
            crate::view::outline_section(host, window_view, cx, window_key)
        }
        crate::state::RightInspectorTab::Comments => {
            let workspace_enabled = host.is_workspace_session(window_key);
            let active_doc = window.active_document_id();
            let sidecar_active = active_doc.and_then(|id| window.sub.sidecar.for_document(id));
            let k_act = wk.clone();
            let k_comp = wk.clone();
            let k_rep = wk.clone();
            let hooks = crate::comments_panel::CommentsPanelHooks::<WorkbenchState> {
                on_action: Rc::new(move |s, action, tx| {
                    crate::workbench_host::dispatch_comment_action(s, &k_act, action, tx);
                }),
                edit_composer: Rc::new(move |s| {
                    &mut s
                        .windows
                        .get_mut(k_comp.as_str())
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .comments_panel
                        .composer_body
                }),
                edit_reply: Rc::new(move |s| {
                    &mut s
                        .windows
                        .get_mut(k_rep.as_str())
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .comments_panel
                        .reply_body
                }),
            };
            crate::comments_panel::view(
                &window.sub.comments_panel,
                sidecar_active,
                workspace_enabled,
                active_doc.is_some(),
                theme,
                hooks,
            )
        }
        crate::state::RightInspectorTab::PluginPanel => {
            let k_reload = wk.clone();
            let k_disable = wk.clone();
            let panel_content = window
                .sub
                .external_plugins
                .render_active_panel_readonly::<WorkbenchState>(
                    theme.dark,
                    theme,
                    move |s, tx| {
                        let err_msg = s
                            .with_window_mut(&k_reload, |w| {
                                let id = w.sub.external_plugins.active_panel_id()?.to_owned();
                                w.sub.external_plugins.reload_plugin(&id).err()
                            })
                            .flatten();
                        if let Some(msg) = err_msg {
                            s.toast_error(&k_reload, msg, tx);
                        }
                    },
                    move |s, _tx| {
                        s.with_window_mut(&k_disable, |w| {
                            if let Some(id) =
                                w.sub.external_plugins.active_panel_id().map(str::to_owned)
                            {
                                w.sub.external_plugins.set_enabled(&id, false);
                            }
                        });
                    },
                );
            rune_kit::scroll_bar(
                &theme.kit(),
                "external-plugin-panel-scroll",
                "external-plugin-panel-scrollbar",
                col().w_full().min_w(0.0).child(panel_content),
            )
            .grow(1.0)
            .w_full()
            .min_w(0.0)
        }
    };

    let mut rail = row()
        .key("outline-inspector")
        .w(width)
        .shrink_by(0.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .clip_rounded(0.0)
        .motion(rune::Spring::NONE)
        .fill(theme.canvas);
    if !is_narrow {
        rail = rail.live_width(&window.outline_width_live);
    }
    rail.child(resize_handle).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .clip_rounded(0.0)
            .child(tab_bar)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(0.0)
                    .clip_rounded(0.0)
                    .child(body),
            ),
    )
}

/// Resolves the visible primary surface, treating a closed Settings panel as
/// returning to `ActiveSurface::Document` even when closed from its own button.
#[must_use]
pub(crate) fn effective_surface(window: &crate::state::WindowState) -> ActiveSurface {
    if window.syntax_studio.is_open() {
        ActiveSurface::SyntaxStudio
    } else if window.settings_panel.is_open() {
        ActiveSurface::Settings
    } else if matches!(
        window.sub.active_surface,
        ActiveSurface::Settings | ActiveSurface::SyntaxStudio
    ) {
        ActiveSurface::Document
    } else {
        window.sub.active_surface.clone()
    }
}

/// Renders the bottom status bar combining `status_chrome::status_bar_view`
/// (with Task Center + Notification Center popovers) and the preserved
/// `document-status` / `status-message` notice region.
pub(crate) fn status_bar_section(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    active: Option<DocumentId>,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let applied = window.settings_panel.applied_settings();
    let plugins = applied.plugins;
    let agent_read_only = applied.mcp.write_mode == pica_settings::McpWriteMode::ReadOnly;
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
                .or_else(|| window.sub.doc_word_stats.peek_latest(id))
                .unwrap_or_else(|| {
                    if doc.text().len() <= 64 * 1024 {
                        crate::usage_stats::count_rope_stats(doc.text())
                    } else {
                        crate::usage_stats::DocumentTextStats::default()
                    }
                });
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
        ActiveSurface::Pdf(path) => {
            window
                .sub
                .pdf_tab(window.sub.dock.active_pane, path)
                .map(|pdf| {
                    let zoom = match pdf.zoom() {
                        crate::pdf_viewer::PdfZoomMode::FitWidth => PdfZoomDisplay::FitWidth,
                        crate::pdf_viewer::PdfZoomMode::FitPage => PdfZoomDisplay::FitPage,
                        crate::pdf_viewer::PdfZoomMode::Custom(scale) => PdfZoomDisplay::Percent(
                            (scale * 100.0).round().clamp(10.0, 500.0) as u16,
                        ),
                    };
                    ActiveTargetStatus::Pdf(PdfStatusInfo {
                        page: pdf.current_page(),
                        page_count: pdf.page_count().max(1),
                        zoom,
                    })
                })
        }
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
        agent_read_only,
        feishu_status,
        target,
    };

    let wk = WinKey::new(window_key);
    let perf_pill = crate::perf_monitor::perf_hud_pill(&state.app.perf_monitor, theme);
    let popovers_open = window.sub.tasks.is_open()
        || window.sub.notifications.is_open()
        || !window.sub.tasks.active().is_empty();
    let rich_bar = if !popovers_open && perf_pill.is_none() {
        let status_sig = {
            use std::hash::{Hash as _, Hasher as _};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            window_key.hash(&mut h);
            state.app.locale.epoch().hash(&mut h);
            theme.cache_signature().hash(&mut h);
            props.viewport_width.to_bits().hash(&mut h);
            props
                .plugins
                .enabled(pica_workbench::plugins::ids::FEISHU)
                .hash(&mut h);
            props
                .plugins
                .enabled(pica_workbench::plugins::ids::MARKDOWN_CHECKS)
                .hash(&mut h);
            props
                .plugins
                .enabled(pica_workbench::plugins::ids::AGENT_REVIEW)
                .hash(&mut h);
            props.problem_count.hash(&mut h);
            props.review_pending_count.hash(&mut h);
            props.agent_read_only.hash(&mut h);
            std::mem::discriminant(&props.feishu_status).hash(&mut h);
            if let Some(fs) = props.feishu_status {
                std::mem::discriminant(&fs).hash(&mut h);
            }
            match props.target {
                None => 0u8.hash(&mut h),
                Some(ActiveTargetStatus::Editor {
                    position,
                    word_count,
                }) => {
                    1u8.hash(&mut h);
                    position.line.hash(&mut h);
                    position.column.hash(&mut h);
                    word_count
                        .map(|w| {
                            (
                                w.total.words,
                                w.total.chars_no_ws,
                                w.total.lines,
                                w.total.reading_seconds,
                                w.selected_words,
                            )
                        })
                        .hash(&mut h);
                }
                Some(ActiveTargetStatus::Pdf(info)) => {
                    2u8.hash(&mut h);
                    info.page.hash(&mut h);
                    info.page_count.hash(&mut h);
                    std::mem::discriminant(&info.zoom).hash(&mut h);
                    if let PdfZoomDisplay::Percent(pct) = info.zoom {
                        pct.hash(&mut h);
                    }
                }
                Some(ActiveTargetStatus::Media(kind)) => {
                    3u8.hash(&mut h);
                    std::mem::discriminant(&kind).hash(&mut h);
                }
            }
            window.sub.tasks.unread_count().hash(&mut h);
            window.sub.tasks.has_unread_failed().hash(&mut h);
            window.sub.tasks.attention().hash(&mut h);
            window.sub.notifications.len().hash(&mut h);
            if let Some(n) = window.sub.notifications.prominent() {
                std::mem::discriminant(&n.severity()).hash(&mut h);
                n.summary().hash(&mut h);
            }
            h.finish()
        };
        rune::region_with(
            format!("workbench-status-bar-region-{window_key}"),
            status_sig,
            || {
                let mut empty_ov = Vec::new();
                el().w_full().child(status_bar_view::<WorkbenchState>(
                    &props,
                    &window.sub.tasks,
                    &window.sub.notifications,
                    theme,
                    &mut empty_ov,
                    wk.on_action_tx(dispatch_status_action),
                ))
            },
        )
    } else {
        let base_bar = status_bar_view::<WorkbenchState>(
            &props,
            &window.sub.tasks,
            &window.sub.notifications,
            theme,
            overlays,
            wk.on_action_tx(dispatch_status_action),
        );
        if let Some(pill) = perf_pill {
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .fill(theme.canvas)
                .child(el().grow(1.0).min_w(0.0).child(base_bar))
                .child(el().pr(8.0).shrink_by(0.0).child(pill))
        } else {
            base_bar
        }
    };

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
