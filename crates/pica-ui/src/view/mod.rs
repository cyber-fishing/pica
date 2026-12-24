//! The editable, Rune-native writing workbench.
//!
//! Rune elements are semantic projections of [`WorkbenchState`], never editable
//! document storage. Documents remain strictly backed by `pica-buffer::Rope` +
//! `pica-markdown` lossless CST + `pica-editor::DocumentSession`/`ViewportProjection`.
//! Documents above 64 top-level blocks virtualize through `El::virtual_rows`;
//! Live mode upgrades frontmatter, math, Mermaid, syntax-highlighted code,
//! interactive 2D tables, callouts, task lists, and local media embeds while
//! immediately revealing source syntax wherever the caret or selection lands.

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::{
    Container, FindHighlights, LeafKind, ListMarker, ProjectionPolicy, RunStyle, TableView,
    ViewportProjection,
};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::DocumentId;
use rune::{Color, Cursor, Cx, El, ScrollSpec, Shadow, Span, TextStyle, col, el, memo, row, text};
use rune_kit::ScrollBar as _;

use crate::document::{
    BlockSnapshot, DocumentSnapshot, LeafSnapshot, TextRun, block_snapshot_projected,
    block_snapshot_projected_for_caret,
};
use crate::input;
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::frontmatter::{
    FrontmatterCard, frontmatter_card_view, set_frontmatter_draft,
};
use crate::rich_islands::highlight::{CodeSource, HighlightSlot, code_body_range_in};
use crate::rich_islands::math::{
    inline_math_box_sized_mode, inline_math_image_sized_mode, inline_math_spans,
};
use crate::rich_islands::media::{
    MediaCallbacks, handle_media_key, leaf_media_embeds, media_island_view_scoped,
    rewrite_image_source_width,
};
use crate::rich_islands::mermaid::is_mermaid_language;
use crate::rich_islands::table::{
    ActiveCellDisplay, TableCallbacks, TableModel, TablePresentationContext, apply_table_op_at,
    enter_table_cell, mount_active_table_menu_overlay, table_island_view_with_edit,
};
use crate::state::{
    CachedSnapshot, WinKey, WindowHost, WindowView, WorkbenchError, WorkbenchRead, WorkbenchState,
};
use crate::theme::{CalloutFamily, WorkbenchTheme, focus_color};
use crate::ui_kit::{button_base, icon_button};
use crate::workbench_chrome::{
    activity_bar_view, effective_surface, inbox_sidebar_view, main_surface_view, menubar_section,
    mount_overlays, outline_inspector_view, outline_inspector_visible, pane_tab_title,
    sidebar_view, status_bar_section,
};
use crate::workbench_host::{ActiveSurface, SidebarTab, handle_editor_file_drop};
use crate::workspace_search::{self, OpenRequest};

pub(crate) mod blocks;
mod chrome_tabs;
mod document;
mod inline_html;
mod launcher;
mod leaves;
mod render_ctx;
#[cfg(test)]
mod tests;
mod titlebar;
pub(crate) use titlebar::{note_label, tab_is_title, tab_parent_label, tab_parents};

pub(crate) use self::blocks::commit_image_width_resize;
pub(crate) use self::blocks::range_anchor_block;
pub(crate) use self::blocks::{footnote_ref_node_ranges, group_footnote_ref_runs};
use self::chrome_tabs::{fast_hash_bytes, surface_tab_view, tab_view};
use self::launcher::welcome_window_view;
use self::render_ctx::{BlockRenderCtx, SharedDocMeta};
pub(crate) use self::{chrome_tabs::*, document::*, inline_html::*, launcher::*, leaves::*};
use crate::document::range_touches_reveal;

pub(crate) const EDITOR_KEY: &str = "editor";
pub(crate) const EDITOR_CARET: &str = "editor-caret";
pub(crate) const EDITOR_CARET_TOP_CAP: &str = "editor-caret-top-cap";
pub(crate) const EDITOR_CARET_MODALITY: &str = "editor-caret-modality";
pub(crate) const SELECTION_MARK: &str = "document-selection-start";
pub(crate) const TRAILING_CARET_KEY: &str = "document-trailing-caret";
pub(crate) const VIRTUALIZE_BLOCK_THRESHOLD: usize = 64;

pub(crate) fn view(state: &WorkbenchState, cx: &mut Cx<WorkbenchState>) -> El {
    cx.disabled_cursor(Cursor::NotAllowed);
    let window_key = WinKey::new(cx.window_key().unwrap_or(crate::state::MAIN_WINDOW_KEY));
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
    let window = window_view.window;
    let writing = crate::workbench_chrome::actions::writing(window);
    let single = titlebar::single_tab(&window_view);
    let tabs_sig = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        single.hash(&mut h);
        active
            .is_some_and(|id| titlebar::tab_is_title(&window_view, id))
            .hash(&mut h);
        window_key.hash(&mut h);
        state.app.locale.epoch().hash(&mut h);
        theme.cache_signature().hash(&mut h);
        is_split.hash(&mut h);
        active_slot.hash(&mut h);
        active.hash(&mut h);
        std::mem::discriminant(&active_surface).hash(&mut h);
        match &active_surface {
            ActiveSurface::Pdf(p) | ActiveSurface::Resource(p) => p.as_str().hash(&mut h),
            _ => {}
        }
        if is_split {
            state.workspace.root().hash(&mut h);
        } else {
            let active_dock_pane = window_view.window.sub.dock.active();
            let open_doc_tabs = window_view.tabs().tabs();
            open_doc_tabs.len().hash(&mut h);
            for &id in open_doc_tabs {
                id.hash(&mut h);
                if window.sub.session_mode.is_quick_note() {
                    window_view
                        .document_and_pane(id)
                        .map(|(doc, _)| doc.revision().get())
                        .hash(&mut h);
                }
                window_view
                    .document_is_dirty(id)
                    .unwrap_or(false)
                    .hash(&mut h);
                window_view
                    .document_path(id)
                    .map(|p| p.as_str())
                    .hash(&mut h);
            }
            if let Some(dock_pane) = active_dock_pane {
                dock_pane.tab_count().hash(&mut h);
                for (handle, tab) in dock_pane.iter_tabs() {
                    handle.hash(&mut h);
                    tab.hash(&mut h);
                    dock_pane.is_preview(tab).hash(&mut h);
                }
            }
            window_view.window.sub.tab_overflow_open.hash(&mut h);
        }
        h.finish()
    };
    let tabs = rune::region_with(
        format!("workbench-tabs-region-{window_key}"),
        tabs_sig,
        || {
            let inner_tabs = if is_split {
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
                    .w(0.0)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(34.0)
                    .gap(4.0)
                    .items_center()
                    .scroll_x();
                let active_dock_pane = window_view.window.sub.dock.active();
                let open_doc_tabs = window_view.tabs().tabs();
                let has_any_tabs = !open_doc_tabs.is_empty()
                    || active_dock_pane.is_some_and(|p| p.tab_count() != 0);
                let parents = titlebar::tab_parents(&window_view);
                let mut rendered_docs = std::collections::BTreeSet::new();
                let mut tab_order_idx = 0usize;
                // Render mixed Document + non-document (PDF, Resource, Folders, Problems, Review,
                // Settings) tabs directly in the active dock pane's true reordered sequence first.
                if let Some(dock_pane) = active_dock_pane {
                    for (_handle, tab) in dock_pane.iter_tabs() {
                        if let crate::dock::PaneTab::Document(id) = tab {
                            if open_doc_tabs.contains(id) && rendered_docs.insert(*id) {
                                let is_active = active == Some(*id)
                                    && active_surface == ActiveSurface::Document;
                                strip = strip.child(tab_view(
                                    &window_view,
                                    &window_key,
                                    active_slot,
                                    *id,
                                    parents.get(id).copied(),
                                    is_active,
                                    dock_pane.is_preview(tab),
                                    tab_order_idx,
                                    theme,
                                ));
                                tab_order_idx += 1;
                            }
                            continue;
                        }
                        let is_active = match (tab, &active_surface) {
                            (crate::dock::PaneTab::Pdf(a), ActiveSurface::Pdf(b))
                            | (crate::dock::PaneTab::Resource(a), ActiveSurface::Resource(b)) => {
                                a == b
                            }
                            (crate::dock::PaneTab::Folders, ActiveSurface::FolderBrowser)
                            | (crate::dock::PaneTab::Problems, ActiveSurface::Problems)
                            | (crate::dock::PaneTab::Tasks, ActiveSurface::Tasks)
                            | (crate::dock::PaneTab::Review, ActiveSurface::Review)
                            | (crate::dock::PaneTab::Artifacts, ActiveSurface::Artifacts)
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
                        tab_order_idx += 1;
                    }
                }
                // Append any document tabs not yet registered in `dock_pane` (e.g. direct unit-test
                // `WindowPane` mutations).
                for &id in open_doc_tabs {
                    if !rendered_docs.insert(id) {
                        continue;
                    }
                    let is_active = active == Some(id) && active_surface == ActiveSurface::Document;
                    let is_preview = active_dock_pane
                        .is_some_and(|p| p.is_preview(&crate::dock::PaneTab::Document(id)));
                    strip = strip.child(tab_view(
                        &window_view,
                        &window_key,
                        active_slot,
                        id,
                        parents.get(&id).copied(),
                        is_active,
                        is_preview,
                        tab_order_idx,
                        theme,
                    ));
                    tab_order_idx += 1;
                }
                if has_any_tabs && !single {
                    row()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .items_center()
                        .gap(4.0)
                        .child(strip)
                        .child(
                            icon_button(
                                "tab-overflow-btn",
                                "▾",
                                crate::i18n::tr("shell.tab_overflow"),
                                24.0,
                                theme,
                                window_key.on_win(move |w| {
                                    w.sub.tab_context_menu = None;
                                    w.sub.tab_overflow_open =
                                        if w.sub.tab_overflow_open == Some(active_slot) {
                                            None
                                        } else {
                                            Some(active_slot)
                                        };
                                }),
                            )
                            .shrink_by(0.0),
                        )
                } else {
                    strip
                }
            };
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .items_center()
                .clip_x()
                .child(inner_tabs)
        },
    );

    let hide_ws_chrome = window_view.window.sub.session_mode.hide_workspace_chrome();
    let is_quick_note = window_view.window.sub.session_mode.is_quick_note();
    let tool_page = window.syntax_studio.is_open()
        || window.settings_panel.is_open()
        || crate::workbench_chrome::actions::tool_tab(&active_surface);
    let menubar = ((!writing && !tool_page && !window.search_open) || window.menu_expanded)
        .then(|| menubar_section(state, &window_key, theme, &mut overlays));
    let activity = if !crate::workbench_chrome::actions::activity_visible(window) {
        el().key("activity-bar-hidden")
    } else {
        activity_bar_view(state, &window_key, theme, &mut overlays)
    };
    let sidebar =
        if window.syntax_studio.is_open() || crate::workbench_chrome::actions::focused(window) {
            el()
        } else if is_quick_note {
            inbox_sidebar_view(&window_view, &window_key, theme)
        } else if hide_ws_chrome {
            el().key("sidebar-hidden")
        } else {
            sidebar_view(state, &window_view, cx, &window_key, theme, &mut overlays)
        };
    let inspector = outline_inspector_view(state, &window_view, cx, &window_key, theme);
    let recovery_banner =
        crate::workbench_chrome::recovery_banner_view(state, &window_view, &window_key, theme);
    let show_find = active_surface == ActiveSurface::Document;
    let scattered_media_banner =
        crate::workbench_chrome::can_show_media_reminder(window).then(|| {
            crate::workbench_chrome::scattered_media_banner_view(
                &window_view,
                &window_key,
                &active_surface,
                theme,
            )
        });
    let find_bar = if show_find {
        el().key("find-bar-slot")
            .w_full()
            .child(find_view(&window_view, cx))
    } else {
        el().key("find-bar-slot")
    };
    let surface = main_surface_view(state, &window_view, cx, &window_key, theme, &mut overlays);
    let status_bar = ((!tool_page && !crate::workbench_chrome::actions::focused(window))
        || (crate::workbench_chrome::actions::tool_tab(&active_surface)
            && crate::workbench_chrome::actions::activity_visible(window))
        || window.sub.notifications.is_open())
    .then(|| {
        status_bar_section(
            state,
            &window_view,
            &window_key,
            active,
            theme,
            &mut overlays,
        )
    });

    window_view
        .window
        .system_reduced_motion
        .set(cx.system_reduced_motion());
    mount_overlays(state, &window_view, cx, &window_key, theme, &mut overlays);

    let titlebar = titlebar::titlebar(
        state,
        &window_view,
        cx,
        &window_key,
        tabs,
        &mut overlays,
        theme,
    );
    let workbench = col()
        .key("workbench")
        .label("Pica writing workspace")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_window_focus(window_key.on_action_tx(|s, k, focused: bool, tx| {
            let has_ws = s.has_workspace;
            let mut modality_changed = false;
            s.with_window_mut(k, |w| {
                let now = tx.clock();
                w.window_focused = focused;
                w.sub.toasts.set_window_focused(focused, now, Some(tx));
                modality_changed = w
                    .input_modality
                    .sync_modifiers(tx.key_modifier_state(), tx.mods());
                if focused {
                    w.input_modality.request_os_probe();
                    w.caret_activity_at = now;
                    w.caret_blink_visible = true;
                    if has_ws && w.sub.session_mode.is_workspace() {
                        w.sub.sidecar.mark_disk_dirty();
                    }
                    tx.wake_at(now + 0.55);
                } else {
                    modality_changed |= w.input_modality.sync_shift(false);
                    w.caret_blink_visible = true;
                    w.file_menu_open = false;
                    w.clear_pointer_gesture();
                    w.sub.dragging_tab = None;
                    w.image_resize_preview = None;
                    w.sub.table_resize_preview = None;
                    w.sub.close_transient_popovers();
                }
            });
            if focused {
                crate::workbench_host::reconcile_open_documents(s, k, tx);
                crate::workbench_host::sync_native_menu(s, k);
            } else {
                s.route(k, |w| {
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
                    for id in w.window.sub.autosave.eligible_on_focus_change(
                        &w.window.settings_panel.applied_settings().files,
                        &dirty_docs,
                        w.window.composition_doc(),
                    ) {
                        let _ = w.save_flow.start_autosave(w.workspace, id);
                    }
                });
            }
            if !modality_changed {
                tx.live_only();
            }
        }))
        .on_layout_tx(window_key.on_action_tx(|s, k, rect: [f32; 4], tx| {
            if let Some(w) = s.windows.get_mut(k) {
                crate::workbench_host::schedule_window_frame_save(
                    w,
                    rect[2],
                    rect[3],
                    tx.window_maximized(),
                );
                if !w.update_viewport(rect[2], rect[3]) {
                    tx.live_only();
                }
            }
        }))
        .child(col().key("workspace-chrome").w_full().child(titlebar))
        .children(menubar)
        .child(
            row()
                .key("workspace-body")
                .motion(rune::Spring::NONE)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(activity)
                .child(sidebar)
                .child(crate::workbench_chrome::document_stage_frame(
                    window,
                    theme,
                    recovery_banner,
                    scattered_media_banner,
                    find_bar,
                    surface,
                ))
                .child(inspector),
        )
        .children(status_bar);

    rune_kit::root(workbench, overlays).on_paste_content(input::paste_content::<WorkbenchState>)
}

/// Computes `(horiz_pad, outer_max_w, avail_width)` for a document pane of width `pane_w`
/// from the user's configured [`pica_settings::TypographySettings`] (`page_margin` and `max_line_width`).
#[must_use]
pub(crate) fn compute_page_column_geometry(
    pane_w: f32,
    typography: &pica_settings::TypographySettings,
) -> (f32, f32, f32) {
    let desired_margin = typography.page_margin.clamp(
        pica_settings::PAGE_MARGIN_MIN,
        pica_settings::PAGE_MARGIN_MAX,
    );
    let max_content_w = typography.max_line_width.clamp(
        pica_settings::MAX_LINE_WIDTH_MIN,
        pica_settings::MAX_LINE_WIDTH_MAX,
    );
    let font_size = typography
        .font_size
        .clamp(pica_settings::FONT_SIZE_MIN, pica_settings::FONT_SIZE_MAX);
    // Cosmetic side margins must never starve the reading/editing column below a
    // font-scaled comfortable measure (~34em, clamped to 520..=680pt and capped
    // by `max_content_w`). On split or narrowed panes margins collapse smoothly
    // down to 16pt instead of eating half the pane and chopping code/prose.
    let comfortable_content = (font_size * 34.0).clamp(520.0, 680.0).min(max_content_w);
    let max_pad_for_content = ((pane_w - comfortable_content) * 0.5).max(16.0);
    let horiz_pad = desired_margin.min(max_pad_for_content);
    let outer_max_w = max_content_w + horiz_pad * 2.0;
    let avail_width = (pane_w - horiz_pad * 2.0).min(max_content_w).max(160.0);
    (horiz_pad, outer_max_w, avail_width)
}

/// A transient visual leaf. Its text is immediately consumed by Rune's text
/// element; it is never stored as the editor's text truth.
struct LeafDisplay {
    text: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize, Option<Color>)>,
    text_decorations: Vec<rune::TextDecoration>,
    baseline_offsets: Vec<(Range<usize>, f32)>,
    span_boxes: Vec<(Range<usize>, rune::SpanBox)>,
    caret_at: Option<usize>,
    highlights: Vec<(Range<usize>, Color)>,
    selection_mark: Option<usize>,
    inline_widgets: Vec<(usize, f32, f32, f32, El)>,
    inline_images: Vec<(Range<usize>, rune::InlineImage)>,
}

fn document_key(id: DocumentId) -> String {
    format!("{id:?}")
}
/// Returns the focused-pane `El::virtual_rows` row key for a stable block ID
/// (`stable_id == None` selects the trailing empty line row), or `None` when
/// the document does not cross `VIRTUALIZE_BLOCK_THRESHOLD` (#599 G1/G4).
pub(crate) fn virtual_row_key_stable(
    id: DocumentId,
    stable_id: Option<u64>,
    block_count: usize,
) -> Option<String> {
    if block_count <= VIRTUALIZE_BLOCK_THRESHOLD {
        return None;
    }
    Some(match stable_id {
        Some(sid) => format!("vrow-{}-s{sid}", document_key(id)),
        None => format!("vrow-{}-trailing", document_key(id)),
    })
}
/// Resolves the focused-pane `El::virtual_rows` row key for `block_index`
/// (`block_index == block_count` selects the trailing empty line row) using
/// `window.virtual_height_table`'s monotonic `stable_id`.
pub(crate) fn virtual_row_key_for_window(
    window: &crate::state::WindowState,
    id: DocumentId,
    block_index: usize,
    block_count: usize,
) -> Option<String> {
    if block_count <= VIRTUALIZE_BLOCK_THRESHOLD {
        return None;
    }
    let sid = (block_index < block_count).then(|| {
        window
            .virtual_height_table
            .borrow()
            .stable_id(id, block_index)
    });
    virtual_row_key_stable(id, sid, block_count)
}
/// Returns the stable element key for one top-level document block (`block-{doc}-s{stable_id}`).
pub(crate) fn stable_block_key(id: DocumentId, stable_id: u64) -> String {
    format!("block-{}-s{stable_id}", document_key(id))
}
/// Resolves the stable element key of top-level `block_index` in `window`.
pub(crate) fn block_key_for_window(
    window: &crate::state::WindowState,
    id: DocumentId,
    block_index: usize,
) -> String {
    let sid = window
        .virtual_height_table
        .borrow()
        .stable_id(id, block_index);
    stable_block_key(id, sid)
}
/// Address a block even when reading mode has no editable caret to scroll to.
pub(crate) fn scrollable_block_key_for_window(
    prefix: &str,
    window: &crate::state::WindowState,
    id: DocumentId,
    index: usize,
    count: usize,
) -> String {
    let base = virtual_row_key_for_window(window, id, index, count)
        .unwrap_or_else(|| block_key_for_window(window, id, index));
    format!("{prefix}{base}")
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

/// Computes a deterministic visual signature for `glossary` so memoized blocks
/// invalidate when entry content, footnote numbering/bodies, or term references
/// change without churning when earlier edits only shift definition byte offsets
/// (which popovers resolve live on click).
fn compute_glossary_signature(glossary: &pica_markdown::GlossaryIndex) -> u64 {
    let mut g_sig: u64 = 0xcbf2_9ce4_8422_2325;
    for e in &glossary.entries {
        g_sig ^= fast_hash_bytes(e.term.as_bytes());
        g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
        g_sig ^= fast_hash_bytes(e.definition.as_bytes());
        g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
        g_sig ^= u64::from(e.mastered);
        g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
        if let Some(vp) = &e.vault_path {
            g_sig ^= fast_hash_bytes(vp.as_bytes());
            g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
        }
    }
    let mut footnotes_acc: u64 = 0;
    for (fid, f) in &glossary.footnotes {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        h ^= fast_hash_bytes(fid.as_bytes());
        h = h.wrapping_mul(0x0100_0000_01b3);
        h ^= u64::from(f.number.unwrap_or(0));
        h = h.wrapping_mul(0x0100_0000_01b3);
        h ^= fast_hash_bytes(f.body_markdown.as_bytes());
        h = h.wrapping_mul(0x0100_0000_01b3);
        footnotes_acc = footnotes_acc.wrapping_add(h);
    }
    g_sig ^= footnotes_acc;
    g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
    for r in &glossary.term_refs {
        g_sig ^= fast_hash_bytes(r.term.as_bytes());
        g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
        g_sig ^= fast_hash_bytes(r.display.as_bytes());
        g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
        g_sig ^= u64::from(r.has_custom_display);
        g_sig = g_sig.wrapping_mul(0x0100_0000_01b3);
    }
    g_sig
}
