//! Unified non-floating docked live preview pane for block math (`$$ ... $$`)
//! and Mermaid (` ```mermaid `) editing in Live WYSIWYG mode.
//!
//! Renders strictly outside `document-scroll` (right split on wide panes,
//! bottom split on narrow panes) so multi-line formulas and diagrams never
//! occlude raw source, never climb onto the titlebar, and stay scrollable
//! without stealing editor focus or caret position.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::ProjectionPolicy;
use pica_markdown::{RedNode, SyntaxKind};
use pica_workspace::DocumentId;
use rune::{El, ScrollSpec, col, row, text};

use crate::i18n::{SIMPLIFIED_CHINESE, current_locale};
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::block_math_preview_immediate;
use crate::rich_islands::mermaid::is_mermaid_language;
use crate::state::{WinKey, WindowHost as _, WindowView, WorkbenchState};
use crate::theme::WorkbenchTheme;

fn range_touches_reveal(range: &Range<BufferOffset>, reveal: &[Range<BufferOffset>]) -> bool {
    reveal
        .iter()
        .any(|r| r.start <= range.end && r.end >= range.start)
}

/// Dock placement computed for an active rich block preview.
#[derive(Clone, Copy, Debug)]
enum PreviewDock {
    Right { width: f32 },
    Bottom { height: f32 },
}

/// Computes non-squeezing dock geometry for the active rich-block preview:
/// - Reserves a font-scaled minimum editing width (`560..=660pt`) for the
///   document editor so clicking into Mermaid/Math never crushes active code
///   or prose lines.
/// - For portrait/compact Mermaid diagrams (e.g. `flowchart TD`), hugs the
///   diagram's intrinsic width instead of stealing 42%+ as empty dark void.
/// - For wide landscape Mermaid diagrams (`flowchart LR`, Gantt, etc.) or
///   narrow viewports where side-by-side would starve the editor, docks cleanly
///   at the bottom so BOTH the code and diagram keep full horizontal width.
fn resolve_preview_dock(
    main_w: f32,
    viewport_h: f32,
    font_size: f32,
    intrinsic_mermaid: Option<[f32; 2]>,
    is_math: bool,
) -> PreviewDock {
    let min_editor_w = (font_size * 34.0 + 32.0).clamp(560.0, 660.0);
    let max_side_w = (main_w * 0.40).clamp(300.0, 460.0).floor();
    let bottom_h = (viewport_h * 0.36).clamp(180.0, 320.0).floor();

    let desired_side_w = if is_math {
        (main_w * 0.38).clamp(300.0, max_side_w).floor()
    } else if let Some([diag_w, diag_h]) = intrinsic_mermaid {
        let is_wide_landscape = diag_w > diag_h * 1.45 && diag_w > max_side_w - 32.0;
        if is_wide_landscape {
            return PreviewDock::Bottom { height: bottom_h };
        }
        (diag_w + 80.0).clamp(260.0, max_side_w).floor()
    } else {
        (main_w * 0.36).clamp(280.0, max_side_w).floor()
    };

    let min_side_w = if is_math { 300.0 } else { 260.0 };
    let available_side = (main_w - min_editor_w).floor();
    if available_side >= min_side_w {
        let width = desired_side_w.min(available_side).min(max_side_w);
        PreviewDock::Right { width }
    } else {
        PreviewDock::Bottom { height: bottom_h }
    }
}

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
    ) {
        PreviewDock::Right { width } => width,
        PreviewDock::Bottom { .. } => 0.0,
    }
}

enum ActiveRichEdit {
    Math {
        block_index: usize,
        exit_offset: BufferOffset,
        body: String,
        eq_label: Option<String>,
    },
    Mermaid {
        block_index: usize,
        node_start: usize,
        exit_offset: BufferOffset,
        source: String,
    },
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
                .grow(1.0)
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
    );
    let pane_w = match dock {
        PreviewDock::Right { width } => width,
        PreviewDock::Bottom { .. } => main_w.max(240.0),
    };
    let inner_w = match dock {
        PreviewDock::Right { .. } => (pane_w - 24.0).clamp(180.0, 560.0),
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
        .child(done_btn);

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

    let mut panel = col()
        .key(root_key)
        .role("complementary")
        .label(heading)
        .fill(theme.paper)
        .shrink_by(0.0)
        .motion(rune::Spring::NONE)
        .child(header)
        .child(scroll_body);

    match dock {
        PreviewDock::Right { width } => {
            panel = panel
                .w(width)
                .h_full()
                .min_h(0.0)
                .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule);
            Some((panel, width))
        }
        PreviewDock::Bottom { height } => {
            panel = panel
                .w_full()
                .min_w(0.0)
                .h(height)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule);
            Some((panel, 0.0))
        }
    }
}

fn detect_active_rich_edit(
    document: &pica_editor::DocumentSession,
    reveal: &[Range<BufferOffset>],
    caret_buffer: BufferOffset,
    math_enabled: bool,
    mermaid_enabled: bool,
    math_numbers: &BTreeMap<usize, String>,
) -> Option<ActiveRichEdit> {
    let syntax = document.syntax();
    let count = syntax.top_level_count();
    if count == 0 {
        return None;
    }
    let probe = reveal.first().map_or(caret_buffer, |r| r.start);
    let idx = syntax
        .top_level_index_at(probe)
        .unwrap_or_else(|| count.saturating_sub(1));
    let candidates = [Some(idx), idx.checked_sub(1)];
    for block_index in candidates.into_iter().flatten() {
        let Some(block_node) = syntax.top_level_block(block_index) else {
            continue;
        };
        let block_range = block_node.range();
        if !range_touches_reveal(&block_range, reveal) {
            continue;
        }
        if let Some(found) = find_active_rich_node(
            document,
            block_index,
            &block_node,
            reveal,
            math_enabled,
            mermaid_enabled,
            math_numbers,
        ) {
            return Some(found);
        }
    }
    None
}

fn find_active_rich_node(
    document: &pica_editor::DocumentSession,
    block_index: usize,
    root: &RedNode,
    reveal: &[Range<BufferOffset>],
    math_enabled: bool,
    mermaid_enabled: bool,
    math_numbers: &BTreeMap<usize, String>,
) -> Option<ActiveRichEdit> {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if !range_touches_reveal(&range, reveal) {
            continue;
        }
        match node.kind() {
            SyntaxKind::MathBlock if math_enabled => {
                let raw = document.text().slice(range.clone()).to_string();
                let body = strip_math_block_delimiters(&raw);
                if body.is_empty() {
                    return None;
                }
                let eq_label = math_numbers
                    .get(&range.start.get())
                    .or_else(|| math_numbers.get(&root.range().start.get()))
                    .cloned();
                let exit_offset = compute_exit_offset(document, &root.range());
                return Some(ActiveRichEdit::Math {
                    block_index,
                    exit_offset,
                    body,
                    eq_label,
                });
            }
            SyntaxKind::FencedCodeBlock if mermaid_enabled => {
                let raw = document.text().slice(range.clone()).to_string();
                let (lang, body) = parse_fenced_block_lang_and_body(&raw);
                if is_mermaid_language(&lang) {
                    let exit_offset = compute_exit_offset(document, &root.range());
                    return Some(ActiveRichEdit::Mermaid {
                        block_index,
                        node_start: range.start.get(),
                        exit_offset,
                        source: body,
                    });
                }
                return None;
            }
            SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::Table => {}
            _ => {
                let children: Vec<_> = node.child_nodes().collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
    None
}

fn compute_exit_offset(
    document: &pica_editor::DocumentSession,
    block_range: &Range<BufferOffset>,
) -> BufferOffset {
    let doc_end = document.text().end();
    if block_range.end < doc_end {
        let tail = document.text().slice(block_range.end..doc_end);
        let skip = tail
            .as_bytes()
            .iter()
            .take_while(|&&b| b == b'\r' || b == b'\n')
            .count();
        let target = block_range.end.get().saturating_add(skip.max(1));
        return BufferOffset::new(target.min(doc_end.get()));
    }
    if block_range.start.get() > 0 {
        let head = document.text().slice(BufferOffset::ZERO..block_range.start);
        let trimmed = head.trim_end_matches(['\r', '\n']);
        return BufferOffset::new(trimmed.len());
    }
    BufferOffset::ZERO
}

fn strip_container_prefix(line: &str) -> &str {
    let mut s = line;
    loop {
        let trimmed = s.trim_start_matches([' ', '\t']);
        if let Some(rest) = trimmed.strip_prefix('>') {
            s = rest.strip_prefix(' ').unwrap_or(rest);
        } else {
            return s;
        }
    }
}

fn strip_math_block_delimiters(raw: &str) -> String {
    let cleaned: String = raw
        .lines()
        .map(strip_container_prefix)
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = cleaned.trim();
    let inner = trimmed
        .strip_prefix("$$")
        .and_then(|s| s.strip_suffix("$$"))
        .or_else(|| {
            trimmed
                .strip_prefix("\\[")
                .and_then(|s| s.strip_suffix("\\]"))
        })
        .unwrap_or(trimmed);
    inner.trim().to_owned()
}

fn parse_fenced_block_lang_and_body(raw: &str) -> (String, String) {
    let lines: Vec<&str> = raw.lines().map(strip_container_prefix).collect();
    let Some(first) = lines.first().map(|l| l.trim()) else {
        return (String::new(), String::new());
    };
    let fence_char = if first.starts_with('`') {
        '`'
    } else if first.starts_with('~') {
        '~'
    } else {
        return (String::new(), String::new());
    };
    let fence_len = first.bytes().take_while(|&b| b == fence_char as u8).count();
    let info = first[fence_len..].trim();
    let lang = info.split_whitespace().next().unwrap_or("").to_owned();
    let mut end = lines.len();
    if end > 1 {
        let last = lines[end - 1].trim();
        if last.len() >= fence_len && last.bytes().all(|b| b == fence_char as u8) {
            end -= 1;
        }
    }
    let body = if end > 1 {
        lines[1..end].join("\n")
    } else {
        String::new()
    };
    (lang, body)
}
