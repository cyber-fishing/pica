//! Pure docking geometry, override state, and active rich-block syntax detection
//! for the docked live preview pane.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_markdown::{RedNode, SyntaxKind};

use crate::rich_islands::mermaid::is_mermaid_language;

/// Explicit per-window user override for docked rich-block preview placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RichPreviewDockOverride {
    Right,
    Bottom,
}

/// Resolved dock placement and resize bounds for an active rich block preview.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PreviewDock {
    Right {
        width: f32,
        min_w: f32,
        max_w: f32,
        default_w: f32,
    },
    Bottom {
        height: f32,
        can_dock_right: bool,
    },
}

pub(super) enum ActiveRichEdit {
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

/// Computes non-squeezing dock geometry for the active rich-block preview:
/// - Reserves a font-scaled minimum editing width (`560..=660pt`) for the
///   document editor so clicking into Mermaid/Math never crushes active code
///   or prose lines.
/// - For portrait/compact Mermaid diagrams (e.g. `flowchart TD`), hugs the
///   diagram's intrinsic width instead of stealing 42%+ as empty dark void.
/// - For wide landscape Mermaid diagrams (`flowchart LR`, Gantt, etc.) or
///   narrow viewports where side-by-side would starve the editor, docks cleanly
///   at the bottom so BOTH the code and diagram keep full horizontal width.
/// - Honors explicit per-window dock overrides (`Right`/`Bottom`) and user-dragged
///   side widths while preserving the non-squeezing minimum editor floor.
pub(super) fn resolve_preview_dock(
    main_w: f32,
    viewport_h: f32,
    font_size: f32,
    intrinsic_mermaid: Option<[f32; 2]>,
    is_math: bool,
    dock_override: Option<RichPreviewDockOverride>,
    custom_side_width: Option<f32>,
) -> PreviewDock {
    let min_editor_w = (font_size * 34.0 + 32.0).clamp(560.0, 660.0);
    let auto_max_side_w = (main_w * 0.40).clamp(300.0, 460.0).floor();
    let drag_max_side_w = (main_w * 0.42).clamp(300.0, 520.0).floor();
    let bottom_h = (viewport_h * 0.36).clamp(180.0, 320.0).floor();
    let min_side_w = if is_math { 300.0 } else { 260.0 };
    let available_side = (main_w - min_editor_w).floor();
    let can_dock_right = available_side >= min_side_w;
    let max_w = available_side.min(drag_max_side_w).max(min_side_w);
    let auto_cap = available_side.min(auto_max_side_w).max(min_side_w);

    let (auto_prefers_bottom, desired_side_w) = if is_math {
        (false, (main_w * 0.38).clamp(min_side_w, auto_cap).floor())
    } else if let Some([diag_w, diag_h]) = intrinsic_mermaid {
        let is_wide_landscape = diag_w > diag_h * 1.45 && diag_w > auto_max_side_w - 32.0;
        let fit_w = (diag_w + 80.0).clamp(min_side_w, auto_cap).floor();
        (is_wide_landscape, fit_w)
    } else {
        (false, (main_w * 0.36).clamp(min_side_w, auto_cap).floor())
    };

    let default_w = desired_side_w.clamp(min_side_w, max_w);
    let use_right = match dock_override {
        Some(RichPreviewDockOverride::Bottom) => false,
        Some(RichPreviewDockOverride::Right) => can_dock_right,
        None => can_dock_right && !auto_prefers_bottom,
    };

    if use_right {
        let width = custom_side_width.map_or(default_w, |w| w.clamp(min_side_w, max_w).floor());
        PreviewDock::Right {
            width,
            min_w: min_side_w,
            max_w,
            default_w,
        }
    } else {
        PreviewDock::Bottom {
            height: bottom_h,
            can_dock_right,
        }
    }
}

fn range_touches_reveal(range: &Range<BufferOffset>, reveal: &[Range<BufferOffset>]) -> bool {
    reveal
        .iter()
        .any(|r| r.start <= range.end && r.end >= range.start)
}

pub(super) fn detect_active_rich_edit(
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
