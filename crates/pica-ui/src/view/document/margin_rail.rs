//! Read-only left-margin source line number rail mounted OUTSIDE `memoized_block_row`
//! so top-of-document newlines never invalidate lower rich-media block caches (#594 Phase 1).

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::ProjectionPolicy;
use pica_markdown::SyntaxKind;
use pica_settings::{HeadingBadgeMode, LiveLineNumbersMode};
use rune::{Cursor, El, col, row, text};

use crate::layout_engine::ResolvedPageRail;
use crate::state::{WinKey, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::view::render_ctx::SharedDocMeta;

/// Indents non-numbered rows (frontmatter card, blank separators, trailing caret)
/// by `rail.rail_total()` so they remain flush with the prose column.
#[must_use]
pub(in crate::view) fn pad_for_margin_rail(
    key: String,
    rail: ResolvedPageRail,
    inner: El,
    no_scroll_anchor: bool,
) -> El {
    let total = rail.rail_total();
    if total <= 0.0 {
        return inner;
    }
    let wrapped = col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .pl(total)
        .motion(rune::Spring::NONE)
        .instant_changes()
        .child(inner);
    if no_scroll_anchor {
        wrapped.no_scroll_anchor()
    } else {
        wrapped
    }
}

/// Wraps a rendered (typically memoized) document block with the read-only left
/// source line number rail when `shared.page_rail.rail_visible` is active.
///
/// Always invoked **outside** `memoized_block_row`: editing line 1 shifts lower
/// blocks' 1-based line numbers only in this cheap 1-text rail wrapper while
/// keeping lower rich blocks (Math, Mermaid, Tables, Code) 100% cache-hit.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(in crate::view) fn wrap_block_with_margin_rail(
    wk: &WinKey,
    key_prefix: &str,
    document: &pica_editor::DocumentSession,
    block_index: usize,
    stable_id: u64,
    block_range: &Range<BufferOffset>,
    policy: ProjectionPolicy,
    shared: &SharedDocMeta,
    theme: WorkbenchTheme,
    caret_in_block: bool,
    inner: El,
) -> El {
    let rail = shared.page_rail;
    if !rail.rail_visible {
        return inner;
    }
    if shared.collapsed_sections.is_block_hidden(block_index) {
        return inner;
    }
    let kind = document.syntax().top_level_kind(block_index);
    let is_blank = kind == Some(SyntaxKind::BlankLines);
    let skip_number = is_blank
        || matches!(
            kind,
            Some(SyntaxKind::Frontmatter | SyntaxKind::LinkReferenceDefinition)
        )
        || crate::view::is_non_visual_folded_block(document.syntax(), document.text(), block_index);
    if skip_number {
        return pad_for_margin_rail(
            format!("{key_prefix}rail-pad-s{stable_id}"),
            rail,
            inner,
            is_blank,
        );
    }

    let text_buf = document.text();
    let start_line = text_buf.offset_to_point(block_range.start).row as usize + 1;
    let end_line = inclusive_end_line(text_buf, block_range, start_line);
    let has_bookmark = shared.resolved_bookmarks.iter().any(|bm| {
        bm.byte_offset >= block_range.start.get() && bm.byte_offset < block_range.end.get()
    });

    let (block_box, heading_level) =
        shared
            .sheet
            .block_box_for_syntax(document.syntax(), text_buf, block_index);
    let (is_first_visible, prev_mb) = shared.sheet.preceding_block_margin_bottom(
        document.syntax(),
        text_buf,
        block_index,
        policy,
        shared.frontmatter.is_some(),
        shared.typography.paragraph_spacing.max(0.0),
    );
    let raw_mt = block_box.collapsed_margin_top(is_first_visible, prev_mb);
    let collapsed_mt = if policy == ProjectionPolicy::LiveWysiwyg
        && block_index > 0
        && document.syntax().top_level_kind(block_index - 1) == Some(SyntaxKind::BlankLines)
    {
        (raw_mt - shared.sheet.paragraph.font.line_px() * 0.5).max(0.0)
    } else {
        raw_mt
    };
    let badge_h = 16.0_f32;
    let top_offset = block_box.anchor_top_offset(badge_h, collapsed_mt);

    let mode = shared.typography.live_line_numbers;
    let merged_heading = shared.typography.heading_badge == HeadingBadgeMode::MergedMargin
        && heading_level.is_some();
    let display_text = if let Some(lvl) = heading_level.filter(|_| merged_heading) {
        if has_bookmark {
            format!("◆H{lvl}")
        } else {
            format!("H{lvl}·{start_line}")
        }
    } else if has_bookmark {
        if mode == LiveLineNumbersMode::FocusHover && !caret_in_block {
            "◆".to_owned()
        } else {
            format!("◆{start_line}")
        }
    } else {
        start_line.to_string()
    };

    let ink = if has_bookmark {
        shared.sheet.lines.rail_bookmark_ink
    } else if caret_in_block {
        shared.sheet.lines.rail_line_ink_active
    } else {
        shared.sheet.lines.rail_line_ink_subtle
    };

    let doc_ref = if shared.doc_rel.is_empty() {
        "document".to_owned()
    } else {
        shared.doc_rel.clone()
    };
    let copy_ref = format!("{doc_ref}:{start_line}");
    let range_desc = if end_line > start_line {
        format!("Lines {start_line}–{end_line}")
    } else {
        format!("Line {start_line}")
    };
    let a11y_label = format!("{range_desc} ({copy_ref})");

    let copy_payload = copy_ref.clone();
    let wk_click = wk.clone();
    // Attach `.group_opacity(0.0, 1.0)` directly on the interactive element
    // itself (same node as `.hover(...)`) so hover state never shadows reveal.
    let mut rail_badge = row()
        .key(format!("{key_prefix}live-line-rail-s{stable_id}"))
        .role("note")
        .label(a11y_label)
        .w(rail.rail_w)
        .h(badge_h)
        .justify_end()
        .items_center()
        .pr(2.0)
        .radius(3.0)
        .cursor(Cursor::Pointer)
        .hover(theme.hover)
        .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
            tx.copy(copy_payload.clone());
            if let Some(w) = s.windows.get_mut(wk_click.as_str()) {
                let msg = crate::i18n::tr_fmt!(
                    "editor.line_ref_copied",
                    ref => copy_payload;
                    "Copied line reference"
                );
                w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
            }
        })
        .child(
            text(display_text)
                .font(theme.mono_xs)
                .color(ink)
                .a11y_hidden(),
        );
    if mode == LiveLineNumbersMode::FocusHover && !caret_in_block && !has_bookmark {
        rail_badge = rail_badge.group_opacity(0.0, 1.0);
    }

    let rail_slot = col()
        .key(format!("{key_prefix}rail-slot-s{stable_id}"))
        .w(rail.rail_w)
        .mr(rail.rail_gap)
        .pt(top_offset)
        .shrink_by(0.0)
        .items_end()
        .child(rail_badge);

    row()
        .key(format!("{key_prefix}rail-row-s{stable_id}"))
        .w_full()
        .min_w(0.0)
        .items_start()
        .hover_group()
        .motion(rune::Spring::NONE)
        .instant_changes()
        .child(rail_slot)
        .child(
            col()
                .key(format!("{key_prefix}rail-body-s{stable_id}"))
                .grow(1.0)
                .min_w(0.0)
                .child(inner),
        )
}

fn inclusive_end_line(
    rope: &pica_buffer::Rope,
    range: &Range<BufferOffset>,
    start_line: usize,
) -> usize {
    let mut end_byte = range.end.get();
    let start_byte = range.start.get();
    if end_byte <= start_byte {
        return start_line;
    }
    let tail_start = end_byte.saturating_sub(2).max(start_byte);
    let tail = rope.slice(BufferOffset::new(tail_start)..BufferOffset::new(end_byte));
    for &b in tail.as_bytes().iter().rev() {
        if (b == b'\n' || b == b'\r') && end_byte > start_byte {
            end_byte -= 1;
        } else {
            break;
        }
    }
    let probe = end_byte.saturating_sub(1).max(start_byte);
    (rope.offset_to_point(BufferOffset::new(probe)).row as usize + 1).max(start_line)
}
