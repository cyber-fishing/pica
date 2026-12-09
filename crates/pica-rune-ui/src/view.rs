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

use pica_buffer::{Bias, BufferOffset, TextSource as _};
use pica_editor::{
    Container, DisplayMap, LeafKind, ListMarker, ProjectionPolicy, RunStyle, TableView, TokenClass,
};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::DocumentId;
use rune::{
    Color, Cursor, Cx, El, InlineBox, ScrollSpec, Span, TextHighlight, TextStyle, col, el, row,
    text,
};

use crate::document::{
    BlockSnapshot, DocumentSnapshot, LeafSnapshot, TextRun, block_snapshot, snapshot,
};
use crate::editor_decorations::{QuickFixPopover, diagnostic_squiggle};
use crate::input;
use crate::rich_islands::frontmatter::{frontmatter_island_view, set_frontmatter_draft};
use crate::rich_islands::highlight::{CodeSource, HighlightSlot};
use crate::rich_islands::math::{block_math_element, inline_math_box, inline_math_spans};
use crate::rich_islands::media::{
    IMAGE_BOX_POINTS, MediaCallbacks, detect_media_embeds, handle_media_key, media_island_view,
};
use crate::rich_islands::mermaid::is_mermaid_language;
use crate::rich_islands::table::{
    TableCallbacks, TableModel, apply_table_op_at, enter_table_cell, table_island_view_configured,
};
use crate::state::{
    CachedSnapshot, WindowHost, WindowView, WorkbenchError, WorkbenchRead, WorkbenchState,
};
use crate::theme::{CalloutFamily, WorkbenchTheme, focus_color};
use crate::workbench_chrome::{
    activity_bar_view, effective_surface, main_surface_view, menubar_section, mount_overlays,
    pane_tab_title, sidebar_view, status_bar_section,
};
use crate::workbench_host::{ActiveSurface, SidebarTab, handle_editor_file_drop};
use crate::workspace_search::{self, OpenRequest};

pub(crate) const EDITOR_KEY: &str = "editor";
pub(crate) const EDITOR_CARET: &str = "editor-caret";
const VIRTUALIZE_BLOCK_THRESHOLD: usize = 64;

/// Builds one native window from the shared workspace and its local pane.
pub(crate) fn view(state: &WorkbenchState, cx: &mut Cx<WorkbenchState>) -> El {
    let window_key = cx
        .window_key()
        .unwrap_or(crate::state::MAIN_WINDOW_KEY)
        .to_owned();
    let Some(window_view) = state.view(Some(&window_key)) else {
        return text("This window is no longer part of the workspace.");
    };
    let theme = crate::settings_host::applied_theme(&window_view, cx.system_dark());
    let active = window_view.active_document();
    let mut overlays: Vec<El> = Vec::new();

    let active_surface = effective_surface(window_view.window);
    let mut tabs = row()
        .key("document-tabs")
        .role("tablist")
        .label("Open documents")
        .grow(1.0)
        .min_w(0.0)
        .min_h(34.0)
        .gap(4.0)
        .items_center()
        .scroll_x();
    for (index, &id) in window_view.tabs().tabs().iter().enumerate() {
        let is_active = active == Some(id) && active_surface == ActiveSurface::Document;
        tabs = tabs.child(tab_view(&window_view, id, is_active, index, theme));
    }
    // Also surface non-document tabs (PDF, Resource, Folders, Problems, Review, Settings)
    // open in the active pane so users can switch or close every surface from the tab bar.
    let active_slot = window_view.window.sub.dock.active_pane;
    if let Some(dock_pane) = window_view.window.sub.dock.active() {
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
            tabs = tabs.child(surface_tab_view(
                &window_view,
                &window_key,
                active_slot,
                tab,
                is_active,
                theme,
            ));
        }
    }

    let menubar = menubar_section(state, &window_key, theme, &mut overlays);
    let activity = activity_bar_view(state, &window_key, theme, &mut overlays);
    let sidebar = sidebar_view(state, &window_view, cx, &window_key, theme, &mut overlays);
    let show_find = active_surface == ActiveSurface::Document;
    let find_bar = if show_find {
        find_view(&window_view, cx)
    } else {
        el()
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
        .gap(10.0)
        .fill(theme.canvas)
        .leading(
            row()
                .items_center()
                .gap(10.0)
                .child(
                    text("Pica")
                        .key("app-header")
                        .font(TextStyle::new(14.0, 620.0).lh(18.0))
                        .color(theme.ink),
                )
                .child(el().w(1.0).h(16.0).fill(theme.rule)),
        )
        .tabs(tabs)
        .trailing(
            row()
                .gap(4.0)
                .items_center()
                .child(crate::window::new_window_button(theme))
                .child(crate::window::command_palette_button(theme)),
        )
        .build(&kit);

    let key_layout = window_key.clone();
    let workbench = col()
        .key("workbench")
        .label("Pica writing workspace")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            if let Some(w) = s.windows.get_mut(&key_layout) {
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
        .child(
            col()
                .key("workspace-chrome")
                .w_full()
                .child(titlebar)
                .child(el().w_full().h(1.0).fill(theme.rule)),
        )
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
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .min_h(0.0)
                        .child(find_bar)
                        .child(surface),
                ),
        )
        .child(status_bar);

    rune_kit::root(workbench, overlays).on_paste_content(input::paste_content::<WorkbenchState>)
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
            tx.scroll_into_view(EDITOR_CARET);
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
            tx.scroll_into_view(EDITOR_CARET);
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
        .child(workspace_search::search_view(
            state.window.search_host.search(),
            crate::settings::resolved_dark(
                crate::settings_host::applied_theme_preference(state),
                cx.system_dark(),
            ),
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

/// The outline section: tracks the active document.
pub(crate) fn outline_section<S: WindowHost>(
    state: &WindowView<'_>,
    cx: &mut Cx<S>,
    _key: &str,
) -> El {
    el().key("outline-section")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(workspace_search::outline_view(
            state.window.search_host.outline(),
            crate::settings::resolved_dark(
                crate::settings_host::applied_theme_preference(state),
                cx.system_dark(),
            ),
            |state, tx| {
                let key = S::event_key(tx).to_owned();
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
            open_request::<S>,
            report::<S>,
        ))
}

fn tab_view(
    state: &WindowView<'_>,
    id: DocumentId,
    active: bool,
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
    let tab_title = if dirty {
        format!("{title} — unsaved")
    } else {
        title.to_owned()
    };
    let tab = row()
        .key(tab_key(id))
        .role("tab")
        .label(format!(
            "{path}{}",
            if dirty { ", unsaved changes" } else { "" }
        ))
        .checked(active)
        .position_in_set(index + 1, state.tabs().tabs().len())
        .focusable(true)
        .min_h(30.0)
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .items_center()
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            state.route(&key, |state| {
                state.window.settings_panel.set_open(false);
                state.window.sub.active_surface = ActiveSurface::Document;
                state.activate(id);
            });
            tx.focus(EDITOR_KEY, false);
        })
        .child(
            text(tab_title)
                .font(theme.ui)
                .color(if active { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
        .child(
            el().key(tab_dirty_key(id))
                .size(5.0, 5.0)
                .radius(3.0)
                .fill(if dirty {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                })
                .label(if dirty { "Unsaved" } else { "Saved" }),
        );
    row()
        .key(tab_item_key(id))
        .shrink()
        .max_w(220.0)
        .items_center()
        .pr(4.0)
        .radius(6.0)
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .border_sides(
            [0.0, 0.0, if active { 2.0 } else { 0.0 }, 0.0],
            theme.accent,
        )
        .hover(theme.hover)
        .child(tab)
        .child(
            row()
                .key(close_key(id))
                .role("button")
                .label(format!("Close {path}"))
                .focusable(true)
                .size(22.0, 22.0)
                .center()
                .radius(4.0)
                .hover(theme.hover)
                .press(theme.hover)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |state: &mut WorkbenchState, tx| {
                    // Dirty close stays open; this window's status carries the reason.
                    let key = WorkbenchState::event_key(tx).to_owned();
                    state.route(&key, |state| {
                        let _ = state.close(id);
                    });
                })
                .child(
                    text("×")
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        )
}

fn surface_tab_view(
    state: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &crate::dock::PaneTab,
    active: bool,
    theme: WorkbenchTheme,
) -> El {
    let title = pane_tab_title(state, tab);
    let tab_act = tab.clone();
    let tab_cls = tab.clone();
    let k_act = window_key.to_owned();
    let k_cls = window_key.to_owned();
    row()
        .key(format!("surface-tab-{}", tab.tab_key()))
        .shrink()
        .max_w(200.0)
        .items_center()
        .pr(4.0)
        .radius(6.0)
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .border_sides(
            [0.0, 0.0, if active { 2.0 } else { 0.0 }, 0.0],
            theme.accent,
        )
        .hover(theme.hover)
        .child(
            row()
                .role("tab")
                .label(title.clone())
                .checked(active)
                .focusable(true)
                .min_h(30.0)
                .pl(10.0)
                .pr(4.0)
                .items_center()
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::activate_pane_tab(s, &k_act, slot, &tab_act, tx);
                })
                .child(
                    text(title)
                        .font(theme.ui)
                        .color(if active { theme.ink } else { theme.muted })
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .role("button")
                .label("Close tab")
                .focusable(true)
                .size(22.0, 22.0)
                .center()
                .radius(4.0)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                    crate::workbench_host::close_pane_tab(s, &k_cls, slot, &tab_cls);
                })
                .child(
                    text("×")
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        )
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
            text("A clear page, when you’re ready")
                .key("empty-title")
                .font(theme.title)
                .color(theme.ink),
        )
        .child(
            text("Open a Markdown document from the workspace to start writing.")
                .key("empty-message")
                .font(theme.ui)
                .color(theme.muted),
        )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn document_view(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let title = state
        .document_path(id)
        .map_or("Unknown document", |path| path.file_name());
    let projection = state.projection().unwrap_or(ProjectionPolicy::RawSource);
    let block_count = state
        .document_and_pane(id)
        .map_or(0, |(doc, _)| doc.syntax().top_level_count());

    let body = if block_count > VIRTUALIZE_BLOCK_THRESHOLD {
        virtualized_document(host, state, window_key, id, projection, theme, scale)
    } else if let Some((document, pane)) = state.document_and_pane(id) {
        let rev = document.revision().get();
        let reveal: Vec<Range<BufferOffset>> = pane
            .selections()
            .iter()
            .map(|selection| selection.range())
            .chain(pane.marked_range())
            .collect();
        let mut cache = state.window.snapshot_cache.borrow_mut();
        let cache_hit = cache.as_ref().is_some_and(|c| {
            c.id == id && c.revision == rev && c.policy == projection && c.reveal == reveal
        });
        if !cache_hit {
            let snap = snapshot(document, pane, projection);
            let display_map = DisplayMap::build(
                document.text(),
                document.syntax(),
                projection,
                &reveal,
                None,
            );
            *cache = Some(CachedSnapshot {
                id,
                revision: rev,
                policy: projection,
                reveal,
                snapshot: snap,
                display_map,
            });
        }
        let cached = cache.as_ref().unwrap_or_else(|| unreachable!("populated"));
        semantic_document(
            host,
            state,
            window_key,
            id,
            &cached.snapshot,
            &cached.display_map,
            &cached.reveal,
            theme,
            scale,
            overlays,
        )
    } else {
        text("This document session is unavailable. Reopen the file and try again.")
            .font(theme.ui)
            .color(theme.error)
            .wrap()
    };

    let compact = state.window.sub.viewport_width < 720.0;
    let horiz_pad = if compact { 20.0 } else { 44.0 };
    let mut header_title = col().min_w(0.0).gap(2.0).child(
        text(title)
            .key("document-title")
            .font(theme.title)
            .color(theme.ink)
            .wrap(),
    );
    if path != title {
        header_title = header_title.child(
            text(path)
                .key("document-path")
                .font(theme.detail)
                .color(theme.muted),
        );
    }
    let doc_header = col()
        .w_full()
        .max_w(1000.0)
        .self_center()
        .px(horiz_pad)
        .pt(18.0)
        .pb(10.0)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(header_title)
                .child(projection_control::<WorkbenchState>(projection, theme)),
        );

    let drop_key = window_key.to_owned();
    let editor = col()
        .key(EDITOR_KEY)
        .role("textbox")
        .label(format!(
            "Edit {path}. Keyboard editing; pointer clicks place the caret, dragging selects."
        ))
        .focusable(true)
        .autofocus()
        .w_full()
        .max_w(1000.0)
        .self_center()
        .min_h(260.0)
        .px(horiz_pad)
        .pt(8.0)
        .pb(80.0)
        .fill(theme.paper)
        .cursor(Cursor::Text)
        .focus_ring(0.0, 0.0, Color::TRANSPARENT)
        .on_focus_change(|state: &mut WorkbenchState, focused, tx| {
            if !focused {
                let key = WorkbenchState::event_key(tx).to_owned();
                state.route(&key, |w| {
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
                });
            }
        })
        .on_key(input::key::<WorkbenchState>)
        .on_drop_files(move |state: &mut WorkbenchState, paths, tx| {
            handle_editor_file_drop(state, &drop_key, paths, tx);
        })
        .on_any_press(crate::pointer::press::<WorkbenchState>)
        .on_pointer_move_local(crate::pointer::drag::<WorkbenchState>)
        .child(body);

    if block_count > VIRTUALIZE_BLOCK_THRESHOLD {
        col()
            .key("document")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(theme.paper)
            .child(doc_header)
            .child(
                col()
                    .key("document-scroll")
                    .role("region")
                    .label(format!("Document: {path}"))
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .fill(theme.paper)
                    .child(editor.grow(1.0).min_h(0.0)),
            )
    } else {
        let kit = theme.kit();
        let scroll_viewport = col()
            .key("document-scroll")
            .role("region")
            .label(format!("Document: {path}"))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(theme.paper)
            .scroll(ScrollSpec::default())
            .child(doc_header)
            .child(editor);
        col()
            .key("document")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(theme.paper)
            .child(
                rune_kit::scroll_bar(
                    &kit,
                    "document-scroll",
                    "document-scrollbar",
                    scroll_viewport,
                )
                .grow(1.0)
                .min_h(0.0),
            )
    }
}

fn projection_control<S: WindowHost>(projection: ProjectionPolicy, theme: WorkbenchTheme) -> El {
    row()
        .key("projection-control")
        .role("group")
        .label("Document projection")
        .padding(2.0)
        .gap(2.0)
        .radius(8.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .child(projection_button::<S>(
            "projection-raw",
            "Source",
            ProjectionPolicy::RawSource,
            projection,
            theme,
        ))
        .child(projection_button::<S>(
            "projection-live",
            "Live preview",
            ProjectionPolicy::LiveWysiwyg,
            projection,
            theme,
        ))
}

fn projection_button<S: WindowHost>(
    key: &'static str,
    label: &'static str,
    policy: ProjectionPolicy,
    current: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    let active = policy == current;
    row()
        .key(key)
        .role("button")
        .label(if active {
            format!("{label}, selected")
        } else {
            format!("Show {label}")
        })
        .checked(active)
        .focusable(true)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(6.0)
        .fill(if active {
            theme.raised
        } else {
            Color::TRANSPARENT
        })
        .border(
            if active { 1.0 } else { 0.0 },
            if active {
                theme.rule
            } else {
                Color::TRANSPARENT
            },
        )
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut S, tx| {
            let key = S::event_key(tx).to_owned();
            state.route(&key, |state| {
                state.set_projection(policy);
            });
        })
        .child(
            text(label)
                .font(theme.detail)
                .color(if active { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

/// Virtualized projection via `El::virtual_rows` for large documents (> 64 top-level blocks).
fn virtualized_document(
    _host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    policy: ProjectionPolicy,
    theme: WorkbenchTheme,
    _scale: f32,
) -> El {
    let Some((document, _pane)) = state.document_and_pane(id) else {
        return text("Document unavailable").color(theme.error);
    };
    let block_count = document.syntax().top_level_count();
    let revision = document.revision().get();
    let typography = crate::settings_host::applied_typography(state);
    let est_h = (theme.source.line_px() * 2.0 + typography.paragraph_spacing).max(28.0);
    let wkey_build = window_key.to_owned();

    col()
        .key("document-virtual-blocks")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    block_count,
                    est_h,
                    move |_: &WorkbenchState, index: usize| {
                        Cow::Owned(block_key(id, revision, index))
                    },
                    move |s: &WorkbenchState, index: usize| {
                        let Some(wv) = s.view(Some(&wkey_build)) else {
                            return el();
                        };
                        let Some((doc, pane)) = wv.document_and_pane(id) else {
                            return el();
                        };
                        let Some(block) = block_snapshot(doc, pane, policy, index) else {
                            return el();
                        };
                        render_virtual_block(&wv, id, revision, &block, policy, theme)
                    },
                ),
        )
}

fn render_virtual_block(
    state: &WindowView<'_>,
    id: DocumentId,
    revision: u64,
    block: &BlockSnapshot,
    policy: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    let Some((document, pane)) = state.document_and_pane(id) else {
        return el();
    };
    let typography = crate::settings_host::applied_typography(state);
    let selection = pane.selections().primary();
    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(selection.head, |r| r.start);
    let preedit = state.composition_text();
    let mut block_el = col()
        .key(block_key(id, revision, block.index))
        .w_full()
        .pb(typography.paragraph_spacing.max(0.0))
        .gap(typography.leaf_spacing.max(0.0));
    for leaf in &block.leaves {
        let mut content = String::new();
        let mut spans = Vec::new();
        let mut caret_at = None;
        for run in &leaf.runs {
            let start = content.len();
            content.push_str(&run.text);
            let end = content.len();
            if end > start {
                spans.push(run_span(run, start..end, &leaf.kind, theme));
            }
            if caret_at.is_none()
                && caret_buffer >= run.range.start
                && caret_buffer <= run.range.end
            {
                let offset = (caret_buffer.get() - run.range.start.get()).min(run.text.len());
                caret_at = Some(start + offset);
            }
        }
        if let Some(at) = caret_at
            && let Some(text_pre) = preedit
            && !text_pre.is_empty()
        {
            content.insert_str(at, text_pre);
            spans.push(
                Span::new(at, at + text_pre.len())
                    .color(theme.preedit)
                    .underline(theme.preedit),
            );
        }
        let display = LeafDisplay {
            text: content,
            spans,
            caret_at,
            highlights: Vec::new(),
            inline_widgets: Vec::new(),
        };
        let is_live = policy == ProjectionPolicy::LiveWysiwyg;
        let _ = document;
        block_el = block_el.child(leaf_element(leaf, display, theme, is_live, None, None));
    }
    block_el
}

/// A transient visual leaf. Its text is immediately consumed by Rune's text
/// element; it is never stored as the editor's text truth.
struct LeafDisplay {
    text: String,
    spans: Vec<Span>,
    caret_at: Option<usize>,
    highlights: Vec<(Range<usize>, Color)>,
    inline_widgets: Vec<(usize, f32, f32, El)>,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn semantic_document(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    snapshot: &DocumentSnapshot,
    map: &DisplayMap,
    reveal: &[Range<BufferOffset>],
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let revision = snapshot.revision.get();
    let Some((document, pane)) = state.document_and_pane(id) else {
        return text("Document unavailable").color(theme.error);
    };
    let applied = state.window.settings_panel.applied_settings();
    let plugins = &applied.plugins;
    let is_live = snapshot.policy == ProjectionPolicy::LiveWysiwyg;
    let typography = crate::settings_host::applied_typography(state);

    let selection = pane.selections().primary();
    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(selection.head, |range| range.start);
    let caret_display = map.to_display(caret_buffer, Bias::Right).get();
    let display_selection = map.buffer_range_to_display_range(&selection.range());
    let preedit = state.composition_text();

    // Collect in-document find matches, 5s agent decorations, and active diagnostics.
    let find_matches: Vec<(Range<pica_editor::DisplayOffset>, bool)> = {
        let find = pane.find();
        let active_idx = find.active();
        find.matches()
            .iter()
            .enumerate()
            .map(|(i, m)| (map.buffer_range_to_display_range(m), active_idx == Some(i)))
            .collect()
    };
    let agent_ranges: Vec<Range<pica_editor::DisplayOffset>> = state
        .window
        .sub
        .agent_decorations
        .snapshots(document)
        .into_iter()
        .map(|snap| map.buffer_range_to_display_range(&snap.range))
        .collect();
    let active_diags = if plugins.enabled(plugin_ids::MARKDOWN_CHECKS) {
        state.window.sub.problems.active_rows()
    } else {
        &[]
    };

    // Local media embeds are synced off-view in `poll_all`; `view()` only reads snapshots.
    let doc_path = state.document_path(id).cloned();
    let doc_rel = doc_path.as_ref().map_or("", |p| p.as_str()).to_owned();
    let media_embeds = if is_live && plugins.enabled(plugin_ids::NOTE_MEDIA) {
        detect_media_embeds(document, pane)
    } else {
        Vec::new()
    };

    let mut caret_rendered = false;
    let mut display_start = 0_usize;
    let mut blocks = col().w_full().gap(typography.paragraph_spacing.max(0.0));

    // Live-mode Frontmatter Card when cursor is outside the frontmatter block.
    let frontmatter_card_shown = is_live
        && !snapshot
            .blocks
            .first()
            .is_some_and(|b| range_touches_reveal(&b.range, reveal));
    if frontmatter_card_shown
        && let Some(card) = frontmatter_island_view::<WorkbenchState>(
            document,
            theme,
            move |s, draft, tx| {
                let k = WorkbenchState::event_key(tx).to_owned();
                s.route(&k, |w| {
                    if let Some(doc_id) = w.active_document()
                        && let Some(pane_id) = w.window.pane.pane(doc_id)
                        && let Some(doc) = w.workspace.document_mut(doc_id)
                    {
                        let _ = set_frontmatter_draft(doc, Some(pane_id), draft);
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
    {
        blocks = blocks.child(card);
    }

    let math_enabled = is_live && plugins.enabled(plugin_ids::MATH_PREVIEW);
    let mermaid_enabled = is_live && plugins.enabled(plugin_ids::MERMAID);
    let highlight_enabled = crate::plugins::syntax_highlighting_active(plugins);
    let table_ops_enabled = plugins.enabled(plugin_ids::TABLE_OPERATIONS);
    let avail_width = (state.window.sub.viewport_width - 360.0).clamp(320.0, 912.0);

    for block in &snapshot.blocks {
        // Detect block-level Callout or Quote container so multi-leaf callouts and
        // blockquotes render as ONE cohesive card/rail rather than split per-leaf boxes.
        let block_callout_kind: Option<String> = if is_live && !block.leaves.is_empty() {
            let first = block.leaves[0].containers.iter().find_map(|c| match c {
                Container::Callout { kind, .. } => Some(kind.clone()),
                _ => None,
            });
            first.filter(|kind| {
                block.leaves.iter().all(|l| {
                    l.containers
                        .iter()
                        .any(|c| matches!(c, Container::Callout { kind: k, .. } if k == kind))
                })
            })
        } else {
            None
        };
        let block_is_quote = is_live
            && block_callout_kind.is_none()
            && !block.leaves.is_empty()
            && block
                .leaves
                .iter()
                .all(|l| l.containers.iter().any(|c| matches!(c, Container::Quote)));
        let skip_block_container = block_callout_kind.is_some() || block_is_quote;

        let mut block_element = col()
            .key(block_key(id, revision, block.index))
            .w_full()
            .gap(typography.leaf_spacing.max(0.0));

        for (leaf_idx, leaf) in block.leaves.iter().enumerate() {
            let display_end = map.to_display(leaf.range.end, Bias::Right).get();
            let is_final_leaf = leaf.range.end == document.text().end();
            let caret_here = !caret_rendered
                && caret_display >= display_start
                && (caret_display < display_end || is_final_leaf && caret_display == display_end);
            let caret_start =
                caret_here.then(|| map.to_display(leaf.range.start, Bias::Right).get());
            let leaf_selection = map.buffer_range_to_display_range(&leaf.range);
            let leaf_revealed = caret_here || range_touches_reveal(&leaf.range, reveal);

            // Hide raw Frontmatter text when Live card is active and cursor is outside.
            if frontmatter_card_shown
                && matches!(leaf.kind, LeafKind::Frontmatter)
                && !leaf_revealed
            {
                display_start = display_end;
                continue;
            }

            // Live Thematic Break hairline.
            if is_live && matches!(leaf.kind, LeafKind::ThematicBreak) && !leaf_revealed {
                block_element = block_element.child(
                    el().key(crate::document::leaf_key(leaf))
                        .w_full()
                        .py(8.0)
                        .child(el().w_full().h(1.0).fill(theme.rule)),
                );
                display_start = display_end;
                continue;
            }

            // Live Block Math (`$$ ... $$`) via RaTeX SVG store.
            if math_enabled && matches!(leaf.kind, LeafKind::MathBlock) && !leaf_revealed {
                let raw = document
                    .text()
                    .slice(leaf.content_range.clone())
                    .to_string();
                let body = raw
                    .trim()
                    .strip_prefix("$$")
                    .and_then(|s| s.strip_suffix("$$"))
                    .unwrap_or(raw.as_str())
                    .trim();
                let click_at = leaf.content_range.start;
                let math_el = block_math_element(&host.app.islands.math, body, theme, scale)
                    .key(crate::document::leaf_key(leaf))
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| w.select_buffer_range(click_at..click_at, false));
                        tx.focus(EDITOR_KEY, false);
                    });
                block_element = block_element.child(wrap_containers(
                    leaf,
                    math_el,
                    theme,
                    is_live,
                    skip_block_container,
                ));
                display_start = display_end;
                continue;
            }

            // Live Mermaid Diagram (`rune-mermaid` GPU vectors + ZoomPan).
            if mermaid_enabled
                && !leaf_revealed
                && let LeafKind::CodeBlock {
                    language: Some(lang),
                } = &leaf.kind
                && is_mermaid_language(lang)
            {
                let (code, _) =
                    extract_fenced_code_body_with_start(document.text(), &leaf.content_range);
                let dkey = format!("mermaid-{id:?}-{}", leaf.content_range.start.get());
                let zkey = dkey.clone();
                let wkey_z = window_key.to_owned();
                let current_zoom = state.window.sub.mermaid_zoom.get(&dkey);
                let diagram = host
                    .app
                    .islands
                    .mermaid
                    .render_zoomable_card::<WorkbenchState>(
                        &dkey,
                        &code,
                        theme,
                        avail_width,
                        current_zoom,
                        move |s| {
                            s.windows
                                .get_mut(&wkey_z)
                                .unwrap_or_else(|| unreachable!("window exists"))
                                .sub
                                .mermaid_zoom
                                .get_mut(&zkey)
                        },
                    );
                block_element = block_element.child(wrap_containers(
                    leaf,
                    diagram,
                    theme,
                    is_live,
                    skip_block_container,
                ));
                display_start = display_end;
                continue;
            }

            // Live Interactive 2D GFM Table (`TableModel` + anchored `TableMenuState`).
            if is_live
                && matches!(leaf.kind, LeafKind::Table)
                && !leaf_revealed
                && let Some(table_view) = TableView::at(document.syntax(), leaf.content_range.start)
            {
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
                    document.text(),
                    &table_view,
                    &proj_runs,
                    document.revision(),
                );
                let wkey_t1 = window_key.to_owned();
                let wkey_t2 = window_key.to_owned();
                let wkey_t3 = window_key.to_owned();
                let wkey_t4 = window_key.to_owned();
                let callbacks = TableCallbacks::<WorkbenchState> {
                    on_cell_click: Rc::new(move |s, table_range, r, c, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(doc_id) = w.active_document()
                                && let Some(pane_id) = w.window.pane.pane(doc_id)
                                && let Some(doc) = w.workspace.document_mut(doc_id)
                            {
                                let _ = enter_table_cell(doc, pane_id, table_range.start, r, c);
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
                    on_hover_op: Rc::new(move |s, op, _| {
                        if let Some(w) = s.windows.get_mut(&wkey_t3) {
                            w.sub.table_menu.hovered_op = op;
                        }
                    }),
                    on_apply_op: Rc::new(move |s, range, op, tx| {
                        if let Some(w) = s.windows.get_mut(&wkey_t4) {
                            w.sub.table_menu.close();
                        }
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(doc_id) = w.active_document()
                                && let Some(pane_id) = w.window.pane.pane(doc_id)
                                && let Some(doc) = w.workspace.document_mut(doc_id)
                            {
                                let _ = apply_table_op_at(doc, pane_id, range.start, &op);
                            }
                        });
                    }),
                };
                let table_el = table_island_view_configured(
                    &model,
                    &state.window.sub.table_menu,
                    theme,
                    callbacks,
                    overlays,
                    table_ops_enabled,
                );
                block_element = block_element.child(wrap_containers(
                    leaf,
                    table_el,
                    theme,
                    is_live,
                    skip_block_container,
                ));
                display_start = display_end;
                continue;
            }

            // Tree-sitter fenced-code highlight spans (when enabled & ready), anchored at
            // the exact buffer offset right after the opening fence line.
            let code_highlights: Option<Vec<(Range<BufferOffset>, Color)>> = if highlight_enabled
                && let LeafKind::CodeBlock {
                    language: Some(lang),
                } = &leaf.kind
            {
                let (code, body_start) =
                    extract_fenced_code_body_with_start(document.text(), &leaf.content_range);
                CodeSource::from_plain(&code, body_start).and_then(|src| {
                    let (_, slot) =
                        host.app
                            .islands
                            .highlight
                            .lookup(&src, lang, document.revision())?;
                    match slot {
                        HighlightSlot::Ready(scopes) => Some(
                            scopes
                                .iter()
                                .flat_map(|sp| src.map_scope(&sp.range, sp.scope))
                                .map(|b| {
                                    (b.range, theme.syntax.code_scope_color(b.scope, theme.ink))
                                })
                                .collect(),
                        ),
                        _ => None,
                    }
                })
            } else {
                None
            };

            // Native inline math widgets (`$...$`) replacing raw TeX inline via `InlineBox`.
            let inline_math_replacements: Vec<(Range<BufferOffset>, f32, f32, El)> =
                if math_enabled && !leaf_revealed {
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
                    inline_math_spans(document.text(), &raw_runs)
                        .into_iter()
                        .filter_map(|sp| {
                            let body_src = document.text().slice(sp.body.clone()).to_string();
                            let (w, h, el) =
                                inline_math_box(&host.app.islands.math, &body_src, theme, scale)?;
                            Some((sp.range, w, h, el))
                        })
                        .collect()
                } else {
                    Vec::new()
                };

            let display = leaf_display(
                leaf,
                leaf_selection.start.get(),
                caret_start.zip(caret_here.then_some(caret_display)),
                snapshot.policy,
                &display_selection,
                &leaf_selection,
                &find_matches,
                &agent_ranges,
                code_highlights.as_deref(),
                inline_math_replacements,
                preedit,
                theme,
            );
            caret_rendered |= display.caret_at.is_some();

            // Active diagnostic squiggle for this leaf (click opens QuickFix popover).
            let leaf_diag = active_diags.iter().enumerate().find(|(_, r)| {
                r.diagnostic.span.start < leaf.range.end && r.diagnostic.span.end > leaf.range.start
            });

            let mut rendered_leaf = leaf_element(
                leaf,
                display,
                theme,
                is_live,
                leaf_diag.map(|(idx, r)| (idx, r.diagnostic.severity)),
                Some(window_key),
            );
            // Style the first leaf of a Live callout block as a crisp bold accent title.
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
                rendered_leaf = row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(
                        text(badge)
                            .font(TextStyle::new(14.0, 650.0).lh(20.0))
                            .color(accent),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(rendered_leaf));
            }

            // Attach embedded local media cards referenced inside this leaf.
            for embed in media_embeds
                .iter()
                .filter(|e| e.range.start >= leaf.range.start && e.range.end <= leaf.range.end)
            {
                let slot = host
                    .app
                    .islands
                    .media
                    .snapshot(&doc_rel, &embed.destination);
                let doc_rev = document.revision();
                let retry_path = doc_path.clone();
                let media_cbs = MediaCallbacks::<WorkbenchState> {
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
                    on_key: Rc::new(|s, doc, dest, ev, _| {
                        s.app.islands.media.player(&doc, &dest).is_some_and(|p| {
                            !matches!(
                                handle_media_key(&p, ev),
                                crate::rich_islands::media::MediaKeyOutcome::Ignored
                            )
                        })
                    }),
                };
                rendered_leaf =
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(rendered_leaf)
                        .child(media_island_view(
                            &doc_rel,
                            embed,
                            slot.as_ref(),
                            theme,
                            avail_width,
                            &media_cbs,
                        ));
            }

            block_element = block_element.child(wrap_containers(
                leaf,
                rendered_leaf,
                theme,
                is_live,
                skip_block_container,
            ));
            display_start = display_end;
        }
        if let Some(kind) = block_callout_kind {
            let family = CalloutFamily::from_kind(&kind);
            let (accent, fill) = theme.callout_colors(family);
            block_element = el()
                .w_full()
                .px(16.0)
                .py(12.0)
                .radius(8.0)
                .fill(fill)
                .border_sides([0.0, 0.0, 0.0, 3.0], accent)
                .child(block_element);
        } else if block_is_quote {
            block_element = el()
                .w_full()
                .pl(16.0)
                .py(2.0)
                .border_sides([0.0, 0.0, 0.0, 3.0], theme.rule)
                .child(block_element);
        }
        blocks = blocks.child(block_element);
    }

    if !caret_rendered {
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
        blocks = blocks.child(
            text(preedit.unwrap_or(""))
                .key("document-trailing-caret")
                .font(theme.source)
                .color(theme.ink)
                .w_full()
                .wrap()
                .spans(spans)
                .inline(
                    0,
                    InlineBox::new(2.0, theme.source.line_px()),
                    caret(theme, theme.source.line_px()).ime_cursor(),
                ),
        );
    }
    blocks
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

/// Wraps a rendered leaf in Live-mode Callout cards, Blockquote left rails,
/// or clickable Task List checkboxes derived strictly from `pica-editor::Container`.
fn wrap_containers(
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
    for container in leaf.containers.iter().rev() {
        match container {
            Container::ListItem {
                marker: ListMarker::Task { checked, at },
                first: true,
            } => {
                let box_at = *at;
                let was_checked = *checked;
                let checkbox = row()
                    .key(format!("task-checkbox-{}", box_at.get()))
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
                            w.toggle_task_at(box_at);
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
                    .items_center()
                    .child(checkbox)
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::Quote if !skip_block_container => {
                out = el()
                    .w_full()
                    .pl(16.0)
                    .border_sides([0.0, 0.0, 0.0, 3.0], theme.rule)
                    .child(out);
            }
            Container::Callout { kind, .. } if !skip_block_container => {
                let family = CalloutFamily::from_kind(kind);
                let (accent, fill) = theme.callout_colors(family);
                out = el()
                    .w_full()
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

#[allow(clippy::too_many_arguments)]
fn leaf_display(
    leaf: &LeafSnapshot,
    display_start: usize,
    caret: Option<(usize, usize)>,
    policy: ProjectionPolicy,
    selection: &Range<pica_editor::DisplayOffset>,
    leaf_selection: &Range<pica_editor::DisplayOffset>,
    find_matches: &[(Range<pica_editor::DisplayOffset>, bool)],
    agent_ranges: &[Range<pica_editor::DisplayOffset>],
    code_highlights: Option<&[(Range<BufferOffset>, Color)]>,
    mut inline_math: Vec<(Range<BufferOffset>, f32, f32, El)>,
    preedit: Option<&str>,
    theme: WorkbenchTheme,
) -> LeafDisplay {
    let mut content = String::new();
    let mut spans = Vec::new();
    let mut caret_at = None;
    let mut highlights: Vec<(Range<usize>, Color)> = Vec::new();
    let mut inline_widgets: Vec<(usize, f32, f32, El)> = Vec::new();
    let mut pending_math: Vec<_> = inline_math
        .drain(..)
        .map(|(r, w, h, el)| (r, Some((w, h, el))))
        .collect();
    for run in &leaf.runs {
        if let Some((_, slot)) = pending_math.iter_mut().find(|(math_range, _)| {
            math_range.start <= run.range.start && run.range.end <= math_range.end
        }) {
            if let Some((w, h, el)) = slot.take() {
                inline_widgets.push((
                    content.len(),
                    w + 4.0,
                    h,
                    row().px(2.0).items_center().child(el),
                ));
            }
            continue;
        }
        let start = content.len();
        content.push_str(&run.text);
        let end = content.len();
        if end > start {
            spans.push(run_span(run, start..end, &leaf.kind, theme));
            if policy == ProjectionPolicy::LiveWysiwyg
                && !matches!(leaf.kind, LeafKind::CodeBlock { .. })
                && run.style.contains(RunStyle::CODE)
                && !run.style.contains(RunStyle::SYNTAX)
            {
                highlights.push((start..end, theme.sunken));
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
        let run_start = display_start + start;
        let run_end = display_start + end;
        if caret_at.is_none()
            && let Some((caret_leaf_start, caret)) = caret
        {
            if caret == run_start {
                caret_at = Some(start);
            } else if caret == run_end {
                caret_at = Some(end);
            } else if caret > run_start && caret < run_end {
                caret_at = Some(start + caret - run_start);
            } else if caret_leaf_start >= run_start && caret_leaf_start <= run_end {
                caret_at = Some(start);
            }
        }
        let _ = policy;
        if preedit.is_none()
            && selection.start < selection.end
            && leaf_selection.start.get() <= run_start
            && leaf_selection.end.get() >= run_end
        {
            let sel_start = selection.start.get().clamp(run_start, run_end) - run_start + start;
            let sel_end = selection.end.get().clamp(run_start, run_end) - run_start + start;
            if sel_start < sel_end {
                highlights.push((sel_start..sel_end, theme.selection));
            }
        }
        for (match_range, is_active) in find_matches {
            if match_range.start < match_range.end {
                let m_start = match_range.start.get().clamp(run_start, run_end) - run_start + start;
                let m_end = match_range.end.get().clamp(run_start, run_end) - run_start + start;
                if m_start < m_end {
                    highlights.push((
                        m_start..m_end,
                        if *is_active {
                            theme.find_active
                        } else {
                            theme.find_match
                        },
                    ));
                }
            }
        }
        for agent_range in agent_ranges {
            if agent_range.start < agent_range.end {
                let a_start = agent_range.start.get().clamp(run_start, run_end) - run_start + start;
                let a_end = agent_range.end.get().clamp(run_start, run_end) - run_start + start;
                if a_start < a_end {
                    highlights.push((a_start..a_end, theme.agent_highlight));
                }
            }
        }
    }
    if caret.is_some() && caret_at.is_none() && leaf.runs.is_empty() {
        caret_at = Some(0);
    }
    let preedit_start = caret_at.and_then(|at| {
        preedit.map(|text| {
            content.insert_str(at, text);
            at
        })
    });
    if let Some(start) = preedit_start {
        let len = preedit.map_or(0, str::len);
        if len > 0
            && let Ok(at_u32) = u32::try_from(start)
            && let Ok(len_u32) = u32::try_from(len)
        {
            let mut shifted = Vec::with_capacity(spans.len() + 2);
            for mut span in spans {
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
            spans = shifted;
        }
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
        caret_at,
        highlights,
        inline_widgets,
    }
}

fn leaf_element(
    leaf: &LeafSnapshot,
    display: LeafDisplay,
    theme: WorkbenchTheme,
    is_live: bool,
    diag: Option<(usize, pica_markdown::DiagnosticSeverity)>,
    window_key: Option<&str>,
) -> El {
    let LeafDisplay {
        text: content,
        spans,
        caret_at,
        highlights,
        inline_widgets,
    } = display;
    let font = leaf_font(leaf, is_live, theme);
    let label = format!("Markdown {:?}: {}", leaf.kind, content);
    let leaf_k = crate::document::leaf_key(leaf);
    let mut element = text(content)
        .key(leaf_k.clone())
        .label(label)
        .font(font)
        .color(theme.ink)
        .w_full()
        .wrap()
        .spans(spans);
    for (at, w, h, widget) in inline_widgets {
        element = element.inline(at, InlineBox::new(w, h), widget);
    }
    if let Some(at) = caret_at {
        element = element.inline(
            at,
            InlineBox::new(2.0, font.line_px()),
            caret(theme, font.line_px()).ime_cursor(),
        );
    }
    for (range, color) in highlights {
        element = element.text_highlight(TextHighlight::new(range, color));
    }

    let mut out = if is_live && let LeafKind::CodeBlock { language } = &leaf.kind {
        let mut card = col()
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(6.0)
            .radius(8.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule);
        if let Some(lang) = language.as_deref().filter(|s| !s.is_empty()) {
            card = card.child(
                row().w_full().justify_end().child(
                    text(lang.to_owned())
                        .font(TextStyle::new(11.0, 520.0).lh(14.0).mono())
                        .color(theme.muted),
                ),
            );
        }
        card.child(element)
    } else {
        element
    };
    if let Some((diag_idx, severity)) = diag
        && let Some(wkey) = window_key
    {
        let anchor = format!("diag-squiggle-{leaf_k}");
        let anchor_cb = anchor.clone();
        let wkey_cb = wkey.to_owned();
        out = col().w_full().gap(1.0).child(out).child(
            el().key(anchor)
                .role("button")
                .label("Show diagnostic quick fix")
                .on_press_tx(move |s: &mut WorkbenchState, _| {
                    if let Some(w) = s.windows.get_mut(&wkey_cb) {
                        w.sub.quickfix_popover = Some(QuickFixPopover {
                            anchor_key: anchor_cb.clone(),
                            diagnostic_index: diag_idx,
                        });
                    }
                })
                .child(diagnostic_squiggle(64.0, severity, theme)),
        );
    }
    out
}

fn caret(theme: WorkbenchTheme, line_px: f32) -> El {
    el().key(EDITOR_CARET)
        .size(2.0, line_px)
        .fill(theme.accent)
        .a11y_hidden()
}

fn leaf_font(leaf: &LeafSnapshot, is_live: bool, theme: WorkbenchTheme) -> TextStyle {
    match leaf.kind {
        LeafKind::Heading { level } => theme.heading_style(level),
        LeafKind::CodeBlock { .. } | LeafKind::Frontmatter | LeafKind::HtmlBlock => theme.source,
        _ if is_live => theme.body,
        _ => theme.source,
    }
}

fn run_span(run: &TextRun, range: Range<usize>, kind: &LeafKind, theme: WorkbenchTheme) -> Span {
    let mut span = Span::new(range.start, range.end);
    if run.style.contains(RunStyle::STRONG) || matches!(kind, LeafKind::Heading { .. }) {
        span = span.bold();
    }
    if run.style.contains(RunStyle::EMPHASIS) {
        span = span.italic();
    }
    if run.style.contains(RunStyle::CODE)
        || run.style.contains(RunStyle::MATH)
        || run.style.contains(RunStyle::HTML)
    {
        span = span.mono();
    }
    if run.style.contains(RunStyle::LINK) {
        span = span.color(theme.accent).underline(theme.accent);
    } else {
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
fn block_key(id: DocumentId, revision: u64, index: usize) -> String {
    format!("block-{}-r{revision}-{index}", document_key(id))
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
        assert_eq!(
            element(&runtime, "app-header").text.as_deref(),
            Some("Pica")
        );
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
        assert!(has_key(&runtime, &block_key(second, 0, 0)));
        assert!(element(&runtime, EDITOR_KEY).focusable);

        runtime.click(&tab_key(first));
        assert_eq!(runtime.state.active_document(), Some(first));
        assert!(element(&runtime, EDITOR_KEY).focused);
        assert!(has_key(&runtime, &block_key(first, 0, 0)));
        let removed = block_key(second, 0, 0);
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
        // A refused quit surfaces through the window's close notice, which the
        // status line renders ahead of ordinary status text.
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
        assert!(runtime.find(&block_key(id, 0, 0)).is_none());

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
        assert!(has_key(&runtime, &block_key(id, 0, 0)));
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
        let windowed_x = element(&runtime, "app-header").rect[0];
        assert!(
            windowed_x >= 78.0,
            "app-header must clear macOS traffic-light inset (got x={windowed_x})"
        );

        runtime.set_chrome_insets(rune::ChromeInsets::default());
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        let fullscreen_x = element(&runtime, "app-header").rect[0];
        assert!(
            fullscreen_x < 24.0,
            "app-header returns to leading edge when traffic lights hide in fullscreen (got x={fullscreen_x})"
        );
    }
}
