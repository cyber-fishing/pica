//! Unified non-floating docked live preview pane for block math (`$$ ... $$`)
//! and Mermaid (` ```mermaid `) editing in Live WYSIWYG mode.
//!
//! Renders strictly outside `document-scroll` (right split on wide panes,
//! bottom split on narrow panes) so multi-line formulas and diagrams never
//! occlude raw source, never climb onto the titlebar, and stay scrollable
//! without stealing editor focus or caret position.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_workspace::DocumentId;
use rune::{El, ScrollSpec, col, row, text};

use crate::i18n::{SIMPLIFIED_CHINESE, current_locale};
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::block_math_preview_immediate;
use crate::state::{WinKey, WindowHost as _, WindowView, WorkbenchState};
use crate::theme::WorkbenchTheme;

use super::rich_preview_dock::{
    ActiveRichEdit, PreviewDock, RichPreviewDockOverride, detect_active_rich_edit,
    resolve_preview_dock,
};

/// Returns the horizontal width (pt) consumed on the right by an active
/// side-by-side rich preview for `document`, or `0.0` when inactive or docked
/// at the bottom. Shared with [`crate::view::SharedDocMeta`] so body islands
/// measure against the true editor column width.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn active_docked_preview_side_width(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    document: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
    is_focused_pane: bool,
    projection: ProjectionPolicy,
    reveal: &[Range<BufferOffset>],
    main_w: f32,
    theme: WorkbenchTheme,
) -> f32 {
    if !is_focused_pane
        || state.window.syntax_studio.is_open()
        || projection != ProjectionPolicy::LiveWysiwyg
        || reveal.is_empty()
    {
        return 0.0;
    }
    let applied = state.window.settings_panel.applied_settings();
    let math_enabled = applied
        .plugins
        .enabled(pica_workbench::plugins::ids::MATH_PREVIEW);
    let mermaid_enabled = applied
        .plugins
        .enabled(pica_workbench::plugins::ids::MERMAID);
    if !math_enabled && !mermaid_enabled {
        return 0.0;
    }
    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(pane.selections().primary().head, |range| range.start);
    let empty_nums = BTreeMap::new();
    let Some(active) = detect_active_rich_edit(
        document,
        reveal,
        caret_buffer,
        math_enabled,
        mermaid_enabled,
        &empty_nums,
    ) else {
        return 0.0;
    };
    let (intrinsic_mermaid, is_math) = match active {
        ActiveRichEdit::Math { .. } => (None, true),
        ActiveRichEdit::Mermaid {
            block_index,
            ref source,
            ..
        } => {
            let live_key = format!("mermaid-live-b{block_index}");
            (
                host.app
                    .islands
                    .mermaid
                    .cached_intrinsic_size_for_key(&live_key, source, theme),
                false,
            )
        }
    };
    match resolve_preview_dock(
        main_w,
        state.window.sub.viewport_height.max(360.0),
        applied.typography.font_size,
        intrinsic_mermaid,
        is_math,
        state.window.sub.rich_preview_dock_override,
        state.window.sub.rich_preview_side_width,
    ) {
        PreviewDock::Right { width, .. } => width,
        PreviewDock::Bottom { .. } => 0.0,
    }
}

/// Detects an active block-math (`$$ ... $$`) or Mermaid (```` ```mermaid ````)
/// edit for the focused pane and builds its docked preview panel plus any
/// right-hand width consumed from the editor column.
#[allow(clippy::too_many_arguments)]
pub(super) fn detect_and_build_docked_preview(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    doc_pane: Option<(
        &pica_editor::DocumentSession,
        &pica_editor::PaneState,
        pica_editor::PaneId,
    )>,
    is_focused_pane: bool,
    studio_preview: bool,
    key_prefix: &str,
    projection: ProjectionPolicy,
    main_w: f32,
    theme: WorkbenchTheme,
    scale: f32,
) -> Option<(El, f32)> {
    if studio_preview || !is_focused_pane {
        return None;
    }
    let (_, pane, pane_id) = doc_pane?;
    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(pane.selections().primary().head, |range| range.start);
    let reveal = crate::document::effective_reveal_ranges(
        pane,
        projection,
        state.window.pointer_reveal_frozen.as_deref(),
    );
    build_docked_rich_preview(
        host,
        state,
        window_key,
        id,
        pane_id,
        key_prefix,
        projection,
        &reveal,
        caret_buffer,
        main_w,
        theme,
        scale,
    )
}

/// Composes `scroll_pane` with an optional docked rich-block preview panel
/// inside a permanent keyed host so opening, closing, or switching between
/// right and bottom docking NEVER changes `document-scroll`'s Rune tree path
/// or resets its scroll offset back to the top of the document.
pub(super) fn compose_with_docked_preview(
    key_prefix: &str,
    scroll_pane: El,
    preview: Option<(El, f32)>,
) -> El {
    let (right_preview, bottom_preview) = match preview {
        Some((pane, side_w)) if side_w > 0.0 => (Some(pane), None),
        Some((pane, _)) => (None, Some(pane)),
        None => (None, None),
    };
    col()
        .key(format!("{key_prefix}document-preview-host"))
        .motion(rune::Spring::NONE)
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(
            row()
                .key(format!("{key_prefix}document-preview-row"))
                .motion(rune::Spring::NONE)
                .w_full()
                .grow(1.5)
                .min_w(0.0)
                .min_h(0.0)
                .child(scroll_pane)
                .children(right_preview),
        )
        .children(bottom_preview)
}

/// Returns `(docked_preview_el, consumed_right_width)` when the focused Live
/// WYSIWYG caret is actively editing a `$$ ... $$` math block or a
/// ```` ```mermaid ```` diagram block.
#[allow(clippy::too_many_arguments)]
fn build_docked_rich_preview(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_id: pica_editor::PaneId,
    key_prefix: &str,
    projection: ProjectionPolicy,
    reveal: &[Range<BufferOffset>],
    caret_buffer: BufferOffset,
    main_w: f32,
    theme: WorkbenchTheme,
    scale: f32,
) -> Option<(El, f32)> {
    if projection != ProjectionPolicy::LiveWysiwyg || reveal.is_empty() {
        return None;
    }
    let document = state.workspace.document(id)?;
    let plugins = &state.window.settings_panel.applied_settings().plugins;
    let math_enabled = plugins.enabled(pica_workbench::plugins::ids::MATH_PREVIEW);
    let mermaid_enabled = plugins.enabled(pica_workbench::plugins::ids::MERMAID);
    if !math_enabled && !mermaid_enabled {
        return None;
    }

    let math_numbers: BTreeMap<usize, String> = state
        .window
        .snapshot_cache
        .borrow()
        .get(&(id, pane_id))
        .and_then(|c| c.doc_meta.borrow().clone())
        .map(|m| (*m.math_block_numbers).clone())
        .unwrap_or_default();

    let active = detect_active_rich_edit(
        document,
        reveal,
        caret_buffer,
        math_enabled,
        mermaid_enabled,
        &math_numbers,
    )?;

    let applied = state.window.settings_panel.applied_settings();
    let (intrinsic_mermaid, is_math) = match &active {
        ActiveRichEdit::Math { .. } => (None, true),
        ActiveRichEdit::Mermaid {
            block_index,
            source,
            ..
        } => {
            let live_key = format!("{key_prefix}mermaid-live-b{block_index}");
            (
                host.app
                    .islands
                    .mermaid
                    .cached_intrinsic_size_for_key(&live_key, source, theme),
                false,
            )
        }
    };
    let dock = resolve_preview_dock(
        main_w,
        state.window.sub.viewport_height.max(360.0),
        applied.typography.font_size,
        intrinsic_mermaid,
        is_math,
        state.window.sub.rich_preview_dock_override,
        state.window.sub.rich_preview_side_width,
    );
    let pane_w = match dock {
        PreviewDock::Right { width, .. } => width,
        PreviewDock::Bottom { .. } => main_w.max(240.0),
    };
    let inner_w = match dock {
        PreviewDock::Right { .. } => (pane_w - 30.0).clamp(180.0, 560.0),
        PreviewDock::Bottom { .. } => (pane_w - 32.0).clamp(200.0, 960.0),
    };
    let zh = current_locale() == SIMPLIFIED_CHINESE;
    let done_label = if zh { "完成" } else { "Done" };
    let wk = WinKey::new(window_key);

    let (root_key, heading, exit_offset, body_el) = match active {
        ActiveRichEdit::Math {
            block_index,
            exit_offset,
            body,
            eq_label,
        } => {
            let sheet = DocumentStyleSheet::resolve(theme, &applied.typography, &applied.styles);
            let rendered = block_math_preview_immediate(
                &host.app.islands.math,
                &body,
                theme,
                &sheet,
                scale,
                eq_label.as_deref(),
                Some(inner_w),
            );
            (
                format!("{key_prefix}math-live-preview-b{block_index}"),
                if zh {
                    "公式实时预览"
                } else {
                    "Math Preview"
                },
                exit_offset,
                rendered,
            )
        }
        ActiveRichEdit::Mermaid {
            block_index,
            node_start,
            exit_offset,
            source,
        } => {
            let elem_key = format!("{key_prefix}mermaid-live-b{block_index}");
            let zoom_key = format!(
                "{}live",
                crate::rich_islands::MermaidZoomMap::diagram_key(id, pane_id, node_start)
            );
            let zoom_lens = wk.lens(|w| &mut w.sub.mermaid_zoom);
            let current_zoom = state.window.sub.mermaid_zoom.get(&zoom_key);
            let rendered = host
                .app
                .islands
                .mermaid
                .render_zoomable_card::<WorkbenchState>(
                    &elem_key,
                    &source,
                    theme,
                    inner_w,
                    current_zoom,
                    move |s| zoom_lens(s).get_mut_for(id, pane_id, node_start),
                    None::<fn(&mut WorkbenchState, &mut rune::Tx)>,
                    None::<fn(&mut WorkbenchState, &mut rune::Tx)>,
                );
            (
                format!("{key_prefix}mermaid-live-preview-b{block_index}"),
                if zh {
                    "Mermaid 实时预览"
                } else {
                    "Mermaid Preview"
                },
                exit_offset,
                rendered,
            )
        }
    };

    let dock_toggle_btn = match dock {
        PreviewDock::Right { .. } => Some((
            RichPreviewDockOverride::Bottom,
            if zh { "下移" } else { "Bottom" },
        )),
        PreviewDock::Bottom {
            can_dock_right: true,
            ..
        } => Some((
            RichPreviewDockOverride::Right,
            if zh { "右移" } else { "Right" },
        )),
        PreviewDock::Bottom {
            can_dock_right: false,
            ..
        } => None,
    }
    .map(|(target_dock, label)| {
        crate::ui_kit::button_base(
            format!("{key_prefix}rich-preview-toggle-dock"),
            label,
            theme,
        )
        .h(22.0)
        .px(8.0)
        .radius(4.0)
        .items_center()
        .on_press(wk.on_tx(move |s, k, tx| {
            s.with_window_mut(k, |w| {
                w.sub.rich_preview_dock_override = Some(target_dock);
            });
            tx.instant();
            tx.focus(s.active_editor_key(k), false);
        }))
        .child(
            text(label)
                .font(theme.caption)
                .color(theme.muted)
                .a11y_hidden(),
        )
    });

    let done_btn =
        crate::ui_kit::button_base(format!("{key_prefix}rich-preview-done"), done_label, theme)
            .h(22.0)
            .px(8.0)
            .radius(4.0)
            .items_center()
            .on_press(wk.on_tx(move |s, k, tx| {
                s.route(k, |w| {
                    w.select_buffer_range(exit_offset..exit_offset, false);
                });
                tx.instant();
                tx.focus(s.active_editor_key(k), false);
            }))
            .child(
                text(done_label)
                    .font(theme.caption)
                    .color(theme.muted)
                    .a11y_hidden(),
            );

    let header = row()
        .key(format!("{key_prefix}rich-preview-header"))
        .w_full()
        .min_w(0.0)
        .h(32.0)
        .px(12.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .child(text(heading).font(theme.mono_xs).color(theme.muted))
        .child(
            row()
                .items_center()
                .gap(4.0)
                .children(dock_toggle_btn)
                .child(done_btn),
        );

    let scroll_body = col()
        .key(format!("{key_prefix}rich-preview-scroll"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .px(12.0)
        .py(12.0)
        .scroll(ScrollSpec::default())
        .items_center()
        .child(body_el);

    let content_col = col()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(header)
        .child(scroll_body);

    match dock {
        PreviewDock::Right {
            width,
            min_w,
            max_w,
            default_w,
        } => {
            if (state.window.sub.rich_preview_width_live.get() - width).abs() > 0.5 {
                state.window.sub.rich_preview_width_live.set(width);
            }
            let k_read = wk.clone();
            let k_live = wk.clone();
            let k_commit = wk.clone();
            let resize_handle = crate::ui_kit::resize_handle::<WorkbenchState>(
                "rich-preview-resize-handle",
                "Resize live preview",
                min_w,
                max_w,
                default_w,
                -1.0,
                theme,
                move |s| s.with_window(&k_read, |w| w.sub.rich_preview_width_live.get()),
                move |s, next| {
                    s.with_window_mut(&k_live, |w| {
                        if (w.sub.rich_preview_width_live.get() - next).abs() > 0.01 {
                            w.sub.rich_preview_width_live.set(next);
                        }
                    });
                },
                move |s, final_w| {
                    s.with_window_mut(&k_commit, |w| {
                        w.sub.rich_preview_side_width = if (final_w - default_w).abs() < 0.5 {
                            None
                        } else {
                            Some(final_w)
                        };
                        w.sub.rich_preview_width_live.set(final_w);
                    });
                },
            );
            let panel = row()
                .key(root_key)
                .role("complementary")
                .label(heading)
                .fill(theme.paper)
                .w(width)
                .live_width(&state.window.sub.rich_preview_width_live)
                .h_full()
                .min_h(0.0)
                .shrink_by(0.0)
                .motion(rune::Spring::NONE)
                .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule)
                .child(resize_handle)
                .child(content_col);
            Some((panel, width))
        }
        PreviewDock::Bottom { height, .. } => {
            let panel = col()
                .key(root_key)
                .role("complementary")
                .label(heading)
                .fill(theme.paper)
                .w_full()
                .min_w(0.0)
                .grow(1.0)
                .min_h(140.0)
                .max_h(height)
                .motion(rune::Spring::NONE)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
                .child(content_col);
            Some((panel, 0.0))
        }
    }
}
