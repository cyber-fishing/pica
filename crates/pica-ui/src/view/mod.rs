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
    block_math_element_styled_numbered, inline_math_box_sized_mode, inline_math_image_sized_mode,
    inline_math_spans,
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

mod blocks;
mod chrome_tabs;
mod document;
mod inline_html;
mod launcher;
mod leaves;
#[cfg(test)]
mod tests;
mod titlebar;
pub(crate) use titlebar::{note_label, tab_is_title, tab_parent_label, tab_parents};

pub(crate) use self::blocks::commit_image_width_resize;
pub(crate) use self::blocks::range_anchor_block;
pub(crate) use self::blocks::{footnote_ref_node_ranges, group_footnote_ref_runs};
use self::chrome_tabs::{fast_hash_bytes, surface_tab_view, tab_view};
use self::launcher::welcome_window_view;
use self::leaves::collect_math_block_numbers;
pub(crate) use self::{chrome_tabs::*, document::*, inline_html::*, launcher::*, leaves::*};
use crate::document::range_touches_reveal;

pub(crate) const EDITOR_KEY: &str = "editor";
pub(crate) const EDITOR_CARET: &str = "editor-caret";
pub(crate) const EDITOR_CARET_TOP_CAP: &str = "editor-caret-top-cap";
pub(crate) const EDITOR_CARET_MODALITY: &str = "editor-caret-modality";
pub(crate) const SELECTION_MARK: &str = "document-selection-start";
pub(crate) const TRAILING_CARET_KEY: &str = "document-trailing-caret";
pub(crate) const VIRTUALIZE_BLOCK_THRESHOLD: usize = 64;

/// Builds one native window from the shared workspace and its local pane.
pub(crate) fn view(state: &WorkbenchState, cx: &mut Cx<WorkbenchState>) -> El {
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
                    .grow(1.0)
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
                        .min_w(0.0)
                        .items_center()
                        .gap(4.0)
                        .child(strip)
                        .child(icon_button(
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
                        ))
                } else {
                    strip
                }
            };
            row().grow(1.0).min_w(0.0).items_center().child(inner_tabs)
        },
    );

    let hide_ws_chrome = window_view.window.sub.session_mode.hide_workspace_chrome();
    let is_quick_note = window_view.window.sub.session_mode.is_quick_note();
    let tool_page = window.syntax_studio.is_open()
        || window.settings_panel.is_open()
        || crate::workbench_chrome::actions::tool_tab(&active_surface);
    let paper_radius = if !window.settings_panel.is_open() && !window.syntax_studio.is_open() {
        12.
    } else {
        0.
    };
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
                w.window_focused = focused;
                modality_changed = w
                    .input_modality
                    .sync_modifiers(tx.key_modifier_state(), tx.mods());
                if focused {
                    w.input_modality.request_os_probe();
                    let now = tx.clock();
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
                    let files = &w.window.settings_panel.applied_settings().files;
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
                    for id in w.window.sub.autosave.eligible_on_focus_change(
                        files,
                        &dirty_docs,
                        composing,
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
                .child(
                    col()
                        .key("workspace-main")
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .min_h(0.0)
                        .motion(rune::Spring::NONE)
                        .child(
                            col()
                                .key("document-stage-card")
                                .motion(rune::Spring::NONE)
                                .w_full()
                                .grow(1.0)
                                .min_h(0.0)
                                .radius(paper_radius)
                                .clip_rounded(paper_radius)
                                .fill(theme.paper)
                                .child(recovery_banner)
                                .children(scattered_media_banner)
                                .child(find_bar)
                                .child(
                                    col()
                                        .key("main-surface-slot")
                                        .motion(rune::Spring::NONE)
                                        .w_full()
                                        .grow(1.0)
                                        .min_h(0.0)
                                        .child(surface),
                                ),
                        ),
                )
                .child(inspector),
        )
        .children(status_bar);

    rune_kit::root(workbench, overlays).on_paste_content(input::paste_content::<WorkbenchState>)
}

/// Precomputed per-frame rendering context shared between `semantic_document`
/// and `virtualized_document` so large (> 64 block) documents keep 100% of
/// highlights, containers, rich islands, and diagnostics while staying O(visible).
struct BlockRenderCtx<'a> {
    host: &'a WorkbenchState,
    state: &'a WindowView<'a>,
    wk: &'a WinKey,
    id: DocumentId,
    pane_id: pica_editor::PaneId,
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
    preedit: Option<crate::input_modality::PreeditDisplay<'a>>,
    find_matches: &'a FindHighlights,
    agent_ranges: &'a [Range<BufferOffset>],
    comment_highlights: &'a [crate::sidecar_host::CommentHighlight],
    inline_hunks: &'a [crate::agent_inline_review::InlineHunkSnapshot],
    inline_conflicts: &'a [crate::agent_inline_review::InlineConflictSnapshot],
    glossary: &'a std::rc::Rc<pica_markdown::GlossaryIndex>,
    math_block_numbers: &'a std::collections::BTreeMap<usize, String>,
    compiled_custom_syntax: &'a pica_markdown::CompiledSyntaxRules,
    custom_blocks: &'a [pica_markdown::CustomBlockMatch],
    protected_ranges: &'a [Range<usize>],
    html_details_blocks: &'a [HtmlDetailsBlock],
    active_diags: &'a [crate::problems::ProblemRow],
    spell_diags: &'a [pica_workbench::SpellDiagnostic],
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
    find_matches: FindHighlights,
    agent_ranges: Vec<Range<BufferOffset>>,
    comment_highlights: Vec<crate::sidecar_host::CommentHighlight>,
    inline_hunks: Vec<crate::agent_inline_review::InlineHunkSnapshot>,
    inline_conflicts: Vec<crate::agent_inline_review::InlineConflictSnapshot>,
    glossary: std::rc::Rc<pica_markdown::GlossaryIndex>,
    glossary_sig: u64,
    math_block_numbers: std::rc::Rc<std::collections::BTreeMap<usize, String>>,
    math_num_sig: u64,
    compiled_custom_syntax: std::rc::Rc<pica_markdown::CompiledSyntaxRules>,
    custom_blocks: std::rc::Rc<Vec<pica_markdown::CustomBlockMatch>>,
    protected_ranges: std::rc::Rc<Vec<Range<usize>>>,
    html_details_blocks: std::rc::Rc<Vec<HtmlDetailsBlock>>,
    custom_syntax_sig: u64,
    doc_path: Option<pica_workspace::WorkspacePath>,
    doc_rel: String,
    note_media_enabled: bool,
    frontmatter: Option<Rc<FrontmatterCard>>,
    math_enabled: bool,
    mermaid_enabled: bool,
    highlight_enabled: bool,
    table_ops_enabled: bool,
    avail_width: f32,
    theme_epoch: u64,
    math_epoch: u64,
    mermaid_epoch: u64,
    highlight_epoch: u64,
    agent_sig: u64,
    inline_review_gen: u64,
    sidecar_tables_sig: u64,
    sidecar_blocks_sig: u64,
    sidecar_comments_sig: u64,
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
        let studio = &state.window.syntax_studio;
        let sheet = if studio.is_open() {
            let theme = studio.preview_dark.map_or_else(
                || crate::settings_host::applied_theme(state, state.window.last_system_dark.get()),
                |dark| WorkbenchTheme::with_accent(dark, applied.appearance.accent),
            );
            crate::layout_engine::DocumentStyleSheet::resolve(
                theme,
                &typography,
                studio.preview_styles(),
            )
        } else {
            crate::settings_host::applied_stylesheet(state, state.window.last_system_dark.get())
        };

        let selection = pane.selections().primary();
        let caret_buffer = pane
            .marked_range()
            .as_ref()
            .map_or(selection.head, |range| range.start);
        let selection_buffer = selection.range();

        let find_matches = state
            .window
            .search_highlights(id, pane_slot, pane, document.revision());
        let inline_hunks = host.app.inline_review.snapshots_for_doc(id, document);
        let inline_conflicts = host
            .app
            .inline_review
            .conflict_snapshots_for_doc(id, document);
        let inline_review_gen = host.app.inline_review.generation();
        let ws_glossary = &state.window.sub.workspace_glossary;
        let ws_custom_rules = if state.window.syntax_studio.is_open() {
            &state.window.syntax_studio.draft_workspace
        } else {
            &state.window.sub.workspace_custom_syntax
        };
        let effective_custom_rules =
            crate::custom_syntax::effective_custom_syntax(&applied.custom_syntax, ws_custom_rules);
        let custom_rules_sig = effective_custom_rules.signature();
        let ws_glossary_epoch = state.window.sub.glossary_epoch as usize;
        let pane_id_opt = state.window.pane_id_for_slot(pane_slot, id);
        let rev_u64 = document.revision().get();
        let cached_meta = pane_id_opt.and_then(|pid| {
            let map = state.window.snapshot_cache.borrow();
            let entry = map
                .get(&(id, pid))
                .filter(|c| c.id == id && c.revision == rev_u64)?;
            let existing = entry
                .doc_meta
                .borrow()
                .as_ref()
                .filter(|m| {
                    m.ws_glossary_len == ws_glossary_epoch
                        && m.custom_syntax_sig == custom_rules_sig
                })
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
            let g_sig = compute_glossary_signature(&glossary);
            let math_nums = collect_math_block_numbers(document.text(), document.syntax());
            let mut m_sig = math_nums.len() as u64;
            for (k, v) in &math_nums {
                m_sig = m_sig.wrapping_mul(0x0100_0000_01b3).wrapping_add(*k as u64);
                m_sig ^= fast_hash_bytes(v.as_bytes());
            }
            let compiled_custom =
                pica_markdown::CompiledSyntaxRules::compile(&effective_custom_rules);
            let custom_blocks = if compiled_custom.block_rules().is_empty() {
                Vec::new()
            } else {
                compiled_custom.scan_blocks(document.syntax(), document.text())
            };
            let protected_ranges = if compiled_custom.inline_rules().is_empty() {
                Vec::new()
            } else {
                pica_markdown::collect_protected_ranges(document.syntax(), document.text())
            };
            let html_details_blocks = scan_html_details_blocks(document.syntax(), document.text());
            let built = crate::state::CachedDocMetadata {
                ws_glossary_len: ws_glossary_epoch,
                glossary: std::rc::Rc::new(glossary),
                glossary_base_sig: g_sig,
                math_block_numbers: std::rc::Rc::new(math_nums),
                math_num_sig: m_sig,
                custom_syntax_sig: custom_rules_sig,
                compiled_custom_syntax: std::rc::Rc::new(compiled_custom),
                custom_blocks: std::rc::Rc::new(custom_blocks),
                protected_ranges: std::rc::Rc::new(protected_ranges),
                html_details_blocks: std::rc::Rc::new(html_details_blocks),
            };
            *entry.doc_meta.borrow_mut() = Some(built.clone());
            Some(built)
        });
        let (
            glossary,
            mut glossary_sig,
            math_block_numbers,
            math_num_sig,
            compiled_custom_syntax,
            custom_blocks,
            protected_ranges,
            html_details_blocks,
            custom_syntax_sig,
        ) = if is_live {
            if let Some(m) = cached_meta {
                let (mb, ms) = if plugins.enabled(plugin_ids::MATH_PREVIEW) {
                    (m.math_block_numbers, m.math_num_sig)
                } else {
                    (std::rc::Rc::new(std::collections::BTreeMap::new()), 0)
                };
                (
                    m.glossary,
                    m.glossary_base_sig,
                    mb,
                    ms,
                    m.compiled_custom_syntax,
                    m.custom_blocks,
                    m.protected_ranges,
                    m.html_details_blocks,
                    m.custom_syntax_sig,
                )
            } else {
                let g = pica_markdown::GlossaryIndex::extract(
                    document.syntax(),
                    document.text(),
                    ws_glossary,
                );
                let g_sig = compute_glossary_signature(&g);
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
                let compiled_custom =
                    pica_markdown::CompiledSyntaxRules::compile(&effective_custom_rules);
                let custom_blocks = if compiled_custom.block_rules().is_empty() {
                    Vec::new()
                } else {
                    compiled_custom.scan_blocks(document.syntax(), document.text())
                };
                let protected_ranges = if compiled_custom.inline_rules().is_empty() {
                    Vec::new()
                } else {
                    pica_markdown::collect_protected_ranges(document.syntax(), document.text())
                };
                let html_details_blocks =
                    scan_html_details_blocks(document.syntax(), document.text());
                (
                    std::rc::Rc::new(g),
                    g_sig,
                    std::rc::Rc::new(mb),
                    m_sig,
                    std::rc::Rc::new(compiled_custom),
                    std::rc::Rc::new(custom_blocks),
                    std::rc::Rc::new(protected_ranges),
                    std::rc::Rc::new(html_details_blocks),
                    custom_rules_sig,
                )
            }
        } else {
            (
                std::rc::Rc::new(pica_markdown::GlossaryIndex::default()),
                0,
                std::rc::Rc::new(std::collections::BTreeMap::new()),
                0,
                std::rc::Rc::new(pica_markdown::CompiledSyntaxRules::default()),
                std::rc::Rc::new(Vec::new()),
                std::rc::Rc::new(Vec::new()),
                std::rc::Rc::new(Vec::new()),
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
        agent_ranges.extend(host.app.inline_review.inserted_buffer_ranges(&inline_hunks));

        let doc_path = state.document_path(id).cloned();
        let doc_rel = doc_path.as_ref().map_or("", |p| p.as_str()).to_owned();

        let frontmatter = if is_live && plugins.enabled(plugin_ids::WORKSPACE_TOOLS) {
            pane_id_opt.and_then(|pid| {
                document::available_frontmatter(
                    state,
                    document,
                    (id, pid),
                    is_read_only,
                    reveal,
                    &find_matches,
                )
            })
        } else {
            None
        };

        let mut agent_sig: u64 = 0xcbf2_9ce4_8422_2325 ^ (agent_ranges.len() as u64);
        for r in &agent_ranges {
            agent_sig ^= (r.start.get() as u64)
                .wrapping_shl(16)
                .wrapping_add(r.end.get() as u64);
            agent_sig = agent_sig.wrapping_mul(0x0100_0000_01b3);
        }
        let pane_w = crate::workbench_chrome::estimated_pane_width(state.window, pane_slot);
        let is_focused_pane =
            pane_slot.is_none_or(|slot| slot == state.window.sub.dock.active_pane);
        let live_theme =
            crate::settings_host::applied_theme(state, state.window.last_system_dark.get());
        let side_preview_w = document::active_docked_preview_side_width(
            host,
            state,
            document,
            pane,
            is_focused_pane,
            policy,
            reveal,
            pane_w,
            live_theme,
        );
        let editor_pane_w = (pane_w - side_preview_w).max(280.0);
        let avail_width = if state.window.syntax_studio.is_open() {
            crate::syntax_studio::preview_width(pane_w, state.window.syntax_studio.focused_style)
        } else {
            compute_page_column_geometry(editor_pane_w, &typography).2
        };
        let highlight_enabled = crate::plugins::syntax_highlighting_active(plugins);
        if highlight_enabled {
            host.app
                .islands
                .highlight
                .advance_owner_revision(id, document.revision());
        }
        let sidecar_doc = state.window.sub.sidecar.for_document(id);
        let selected_comment = state.window.sub.comments_panel.selected_thread.as_deref();
        let comment_highlights = if is_live {
            sidecar_doc
                .map(|s| s.comment_highlights(selected_comment))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut sidecar_tables_sig = sidecar_doc.map_or(0, |s| s.tables_sig);
        if let Some((ref tk, col, w)) = state.window.sub.table_resize_preview {
            sidecar_tables_sig ^=
                fast_hash_bytes(tk.as_bytes()) ^ ((col as u64) << 32) ^ u64::from(w.to_bits());
        }
        let mut sidecar_blocks_sig = sidecar_doc.map_or(0, |s| s.blocks_sig);
        for &(did, (blk, offset)) in &state.window.sub.ephemeral_code_wrap {
            if did == id {
                sidecar_blocks_sig = sidecar_blocks_sig.wrapping_mul(0x0100_0000_01b3)
                    ^ (offset as u64).rotate_left(32)
                    ^ ((blk as u64) | 0x8000_0000);
            }
        }
        for &(did, (blk, offset)) in &state.window.sub.ephemeral_folded_code {
            if did == id {
                sidecar_blocks_sig = sidecar_blocks_sig.wrapping_mul(0x0100_0000_01b3)
                    ^ (offset as u64).rotate_left(32)
                    ^ ((blk as u64) | 0x4000_0000);
            }
        }
        let mut sidecar_comments_sig = sidecar_doc.map_or(0, |s| s.comments_sig);
        if let Some(sel_id) = selected_comment {
            sidecar_comments_sig ^= fast_hash_bytes(sel_id.as_bytes());
        }
        Self {
            typography,
            sheet,
            caret_buffer,
            selection_buffer,
            find_matches,
            agent_ranges,
            comment_highlights,
            inline_hunks,
            inline_conflicts,
            glossary,
            glossary_sig,
            math_block_numbers,
            math_num_sig,
            compiled_custom_syntax,
            custom_blocks,
            protected_ranges,
            html_details_blocks,
            custom_syntax_sig,
            doc_path,
            doc_rel,
            note_media_enabled: is_live && plugins.enabled(plugin_ids::NOTE_MEDIA),
            frontmatter,
            math_enabled: is_live && plugins.enabled(plugin_ids::MATH_PREVIEW),
            mermaid_enabled: is_live && plugins.enabled(plugin_ids::MERMAID),
            highlight_enabled,
            table_ops_enabled: !is_read_only
                && state.window.pane.tabs().active() == Some(id)
                && state.window.active_pane_id(id) == pane_id_opt
                && !crate::workbench_chrome::actions::focused(state.window)
                && plugins.enabled(plugin_ids::TABLE_OPERATIONS),
            avail_width,
            theme_epoch: state.window.sub.theme_epoch,
            math_epoch: host.app.islands.math.ready_epoch(),
            mermaid_epoch: host.app.islands.mermaid.ready_epoch(),
            highlight_epoch: host.app.islands.highlight.ready_epoch(),
            agent_sig,
            inline_review_gen,
            sidecar_tables_sig,
            sidecar_blocks_sig,
            sidecar_comments_sig,
        }
    }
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

impl<'a> BlockRenderCtx<'a> {
    #[allow(clippy::too_many_arguments)]
    fn from_shared(
        host: &'a WorkbenchState,
        state: &'a WindowView<'a>,
        wk: &'a WinKey,
        id: DocumentId,
        pane_id: pica_editor::PaneId,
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
        let active_diags = if state.window.sub.problems.active_doc_id() == Some(id)
            && state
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
            state.composition_display_for(id, pane_id)
        } else {
            None
        };
        let spell_diags = if preedit.is_some() {
            &[]
        } else {
            state
                .window
                .sub
                .spell
                .diagnostics_for_doc(id, document.revision())
        };
        Self {
            host,
            state,
            wk,
            id,
            pane_id,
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
            comment_highlights: &shared.comment_highlights,
            inline_hunks: &shared.inline_hunks,
            inline_conflicts: &shared.inline_conflicts,
            glossary: &shared.glossary,
            math_block_numbers: &shared.math_block_numbers,
            compiled_custom_syntax: &shared.compiled_custom_syntax,
            custom_blocks: &shared.custom_blocks,
            protected_ranges: &shared.protected_ranges,
            html_details_blocks: &shared.html_details_blocks,
            active_diags,
            spell_diags,
            doc_path: shared.doc_path.as_ref(),
            doc_rel: &shared.doc_rel,
            note_media_enabled: shared.note_media_enabled,
            frontmatter_card_shown: shared.frontmatter.is_some(),
            math_enabled: shared.math_enabled,
            mermaid_enabled: shared.mermaid_enabled,
            highlight_enabled: shared.highlight_enabled,
            table_ops_enabled: shared.table_ops_enabled,
            avail_width: shared.avail_width,
            key_prefix,
        }
    }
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
/// Returns the focused-pane `El::virtual_rows` row key for `block_index`
/// (`block_index == block_count` selects the trailing empty line row), or
/// `None` when the document does not cross `VIRTUALIZE_BLOCK_THRESHOLD`.
pub(crate) fn virtual_row_key(
    id: DocumentId,
    block_index: usize,
    block_count: usize,
) -> Option<String> {
    if block_count <= VIRTUALIZE_BLOCK_THRESHOLD {
        return None;
    }
    Some(format!("vrow-{}-{block_index}", document_key(id)))
}
/// Address a block even when reading mode has no editable caret to scroll to.
pub(crate) fn scrollable_block_key_in(
    prefix: &str,
    id: DocumentId,
    index: usize,
    count: usize,
) -> String {
    let base = virtual_row_key(id, index, count).unwrap_or_else(|| block_key(id, index));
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
pub(crate) fn block_key(id: DocumentId, index: usize) -> String {
    format!("block-{}-{index}", document_key(id))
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
