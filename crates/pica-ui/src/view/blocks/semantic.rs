//! Top-level semantic leaf and block rendering dispatch.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    containers::*, leaf_islands::*, leaf_render::*, math_wrappers::*, review_media::*,
    table_code::*,
};

pub(super) enum LeafRenderOutcome {
    Skip,
    BlankSpacer(El),
    Rendered(El),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_semantic_leaf(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf_idx: usize,
    leaf: &LeafSnapshot,
    leaf_count: usize,
    outer: &OutermostBlockContainer,
    caret_here: bool,
    leaf_revealed: bool,
    caret_rendered: &mut bool,
    overlays: &mut Option<&mut Vec<El>>,
    leaf_hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    active_hunk_id: Option<u64>,
    inline_diff_mode: crate::agent_inline_review::InlineDiffViewMode,
) -> LeafRenderOutcome {
    let theme = ctx.theme;
    let is_live = ctx.is_live;

    // Collapsible document-bottom Glossary Card for pure `*[Term]: Definition` blocks.
    if is_live
        && !leaf_revealed
        && leaf_count == 1
        && !ctx.active_find_in(&leaf.range)
        && let Some(gl_block) = ctx.glossary.glossary_block_at(block.index)
    {
        return LeafRenderOutcome::BlankSpacer(render_glossary_leaf_card(ctx, gl_block));
    }

    // Collapse completely folded LinkReferenceDefinition and HTML comment blocks.
    if is_live
        && !leaf_revealed
        && matches!(leaf.kind, LeafKind::Definition | LeafKind::HtmlBlock)
        && leaf.runs.is_empty()
    {
        return LeafRenderOutcome::Skip;
    }

    // Read-Only BlankLines spacer using the exact same single-source blank-line
    // height as LiveWysiwyg so toggling Live <-> Reading has 1:1 vertical parity (#598 M1.4).
    if ctx.policy.is_read_only() && matches!(leaf.kind, LeafKind::Blank) {
        let raw_blank = ctx.document.text().slice(leaf.range.clone());
        let newline_count = raw_blank.as_bytes().iter().filter(|&&b| b == b'\n').count();
        let spacer_h = ctx.sheet.blank_lines_height(newline_count);
        return LeafRenderOutcome::BlankSpacer(
            el().key(format!(
                "{}blank-sep-b{}-{}",
                ctx.key_prefix, block.index, leaf.index
            ))
            .w_full()
            .h(spacer_h),
        );
    }

    let wrap_leaf = |inner: El| {
        wrap_containers(
            ctx.key_prefix,
            block.index,
            block.range.start,
            leaf,
            inner,
            theme,
            &ctx.sheet,
            ctx.glossary.as_ref(),
            is_live,
            outer.skip_outermost(),
        )
    };

    if is_live && matches!(leaf.kind, LeafKind::ThematicBreak) && !leaf_revealed {
        let hr = ctx.sheet.thematic_break;
        let stable_id = ctx.block_stable_id(block.index);
        let hr_el = el()
            .key(format!(
                "{}{}",
                ctx.key_prefix,
                crate::document::stable_leaf_key(stable_id, leaf.index)
            ))
            .w_full()
            .py(hr.padding_y.max(4.0))
            .child(
                el().w_full()
                    .h(ctx.sheet.lines.thematic_break_thickness)
                    .fill(ctx.sheet.lines.thematic_break_color),
            );
        return LeafRenderOutcome::Rendered(wrap_leaf(hr_el));
    }

    if ctx.math_enabled
        && is_live
        && matches!(leaf.kind, LeafKind::MathBlock)
        && (!leaf_revealed
            || crate::rich_editor::has_closing_math_fence(
                ctx.document.text().slice(leaf.range.clone()).as_ref(),
            ))
    {
        return LeafRenderOutcome::Rendered(wrap_leaf(render_math_block_leaf(
            ctx, block, leaf, caret_here,
        )));
    }

    if ctx.mermaid_enabled
        && is_live
        && let LeafKind::CodeBlock {
            language: Some(lang),
        } = &leaf.kind
        && is_mermaid_language(lang)
        && (!leaf_revealed
            || crate::rich_editor::has_closing_code_fence(
                ctx.document.text().slice(leaf.range.clone()).as_ref(),
            ))
    {
        return LeafRenderOutcome::Rendered(wrap_leaf(render_mermaid_leaf(
            ctx, block, leaf, caret_here,
        )));
    }

    if let Some(table_el) =
        try_render_table_leaf(ctx, block, leaf, leaf_revealed, caret_rendered, overlays)
    {
        return LeafRenderOutcome::Rendered(wrap_leaf(table_el));
    }

    let extras = collect_leaf_inline_extras(ctx, block, leaf, outer.is_quote);
    let glossary_for_leaf = (is_live
        && !leaf_revealed
        && matches!(leaf.kind, LeafKind::Paragraph)
        && (!ctx.glossary.entries.is_empty() || !ctx.glossary.term_refs.is_empty()))
    .then_some((
        ctx.glossary.as_ref(),
        ctx.id,
        block.index,
        ctx.key_prefix,
        ctx.wk.as_str(),
    ));
    let custom_inline_for_leaf = (is_live
        && !leaf_revealed
        && crate::custom_syntax::leaf_supports_custom_inline(&leaf.kind)
        && !ctx.compiled_custom_syntax.inline_rules().is_empty())
    .then_some((ctx.compiled_custom_syntax, ctx.protected_ranges));
    let inline_annotations = if is_live
        && !matches!(
            leaf.kind,
            LeafKind::CodeBlock { .. }
                | LeafKind::MathBlock
                | LeafKind::Frontmatter
                | LeafKind::HtmlBlock
                | LeafKind::Table
                | LeafKind::Blank
        )
        && ctx
            .document
            .text()
            .chunks_in_range(leaf.range.clone())
            .any(|chunk| chunk.as_bytes().iter().any(|&b| b == b'&' || b == b'<'))
    {
        let ann = collect_inline_rich_annotations(
            ctx.document.syntax(),
            ctx.document.text(),
            block.index,
            &leaf.range,
            ctx.reveal,
            ctx.policy.is_read_only(),
        );
        (!ann.is_empty()).then_some(ann)
    } else {
        None
    };

    let leaf_spell_diags: Vec<&pica_workbench::SpellDiagnostic> = if ctx.spell_diags.is_empty() {
        Vec::new()
    } else {
        ctx.spell_diags
            .iter()
            .filter(|d| {
                d.range.start < leaf.range.end.get() && d.range.end > leaf.range.start.get()
            })
            .collect()
    };

    let display = leaf_display(
        leaf,
        caret_here.then_some(ctx.caret_buffer),
        ctx.policy,
        &ctx.selection_buffer,
        ctx.find_matches,
        ctx.agent_ranges,
        ctx.comment_highlights,
        &extras.leaf_diags,
        &leaf_spell_diags,
        extras.code_highlights.as_deref(),
        extras.inline_replacements,
        extras.inline_images,
        extras.inline_anchors,
        glossary_for_leaf,
        custom_inline_for_leaf,
        inline_annotations.as_ref(),
        ctx.preedit,
        theme,
        &ctx.sheet,
    );
    *caret_rendered |= display.caret_at.is_some();

    let empty_callout_title = leaf_idx == 0
        && outer.callout_kind.is_some()
        && !leaf_revealed
        && display.text.trim().is_empty();

    let mut rendered_leaf = render_default_leaf(
        ctx,
        block,
        leaf,
        caret_here,
        leaf_revealed,
        outer.is_quote,
        display,
        &extras.leaf_diags,
        overlays,
    );

    if leaf_idx == 0
        && let Some(kind) = &outer.callout_kind
    {
        rendered_leaf = render_callout_title_row(
            ctx,
            block,
            leaf,
            kind,
            outer.callout_fold,
            outer.callout_fold_key.as_deref(),
            outer.callout_is_collapsed,
            empty_callout_title,
            rendered_leaf,
        );
    }

    let mut leaf_node = wrap_leaf(rendered_leaf);
    if !leaf_hunks.is_empty() {
        let is_active = active_hunk_id.is_some_and(|aid| leaf_hunks.iter().any(|h| h.id == aid));
        leaf_node = wrap_block_with_inline_review(
            ctx,
            leaf_node,
            leaf_hunks,
            is_active,
            ctx.policy.is_read_only(),
            inline_diff_mode,
            theme,
        );
    }
    LeafRenderOutcome::Rendered(leaf_node)
}

pub(in crate::view) fn render_semantic_block(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    initial_prev_buf_end: BufferOffset,
    caret_rendered: &mut bool,
    mut overlays: Option<&mut Vec<El>>,
) -> El {
    let is_live = ctx.is_live;

    let stable_id = ctx.block_stable_id(block.index);
    let root_block_key = format!("{}{}", ctx.key_prefix, stable_block_key(ctx.id, stable_id));

    // Oversized blocks are represented by a bounded raw paragraph. Use
    // the validated opening block, not its temporary leaf classification.
    if block.index == 0 && ctx.frontmatter_card_shown {
        return el().key(root_block_key).w_full().h(0.).no_scroll_anchor();
    }

    if is_live && ctx.collapsed_sections.is_block_hidden(block.index) {
        return el().key(root_block_key).w_full().h(0.).no_scroll_anchor();
    }

    if let Some(custom_el) = try_render_custom_block(ctx, block) {
        return custom_el;
    }

    let inside_expanded_details = match try_render_html_details_block(ctx, block) {
        DetailsBlockAction::Render(el) => return el,
        DetailsBlockAction::Continue { inside_expanded } => inside_expanded,
    };

    let outer = detect_outermost_container(ctx, block);
    let mut block_element = col().w_full().gap(if is_live {
        ctx.typography.leaf_spacing.max(0.0)
    } else {
        0.0
    });
    let mut collapsed_blank_only = ctx.policy.is_read_only() && !block.leaves.is_empty();
    let is_blank_block = ctx.document.syntax().top_level_kind(block.index)
        == Some(pica_markdown::SyntaxKind::BlankLines)
        || (!block.leaves.is_empty()
            && block
                .leaves
                .iter()
                .all(|l| matches!(l.kind, LeafKind::Blank)));
    let all_blank_leaves = is_live && is_blank_block;
    if let Some(total_bytes) = block.oversized_bytes {
        block_element =
            block_element.child(render_oversized_block_notice(ctx, block.index, total_bytes));
    }

    let mut prev_buf_end = initial_prev_buf_end;
    let leaf_count = block.leaves.len();
    let active_hunk_id = ctx.host.app.inline_review.active_hunk_id();
    let inline_diff_mode = ctx.host.app.inline_review.view_mode();
    let (leaf_hunks_map, block_level_hunks) = partition_block_hunks(ctx, block);
    let trailing_empty_line =
        crate::document::has_trailing_empty_line(ctx.document.text(), ctx.policy);

    for (leaf_idx, leaf) in block.leaves.iter().enumerate() {
        let leaf_upper = if leaf_idx + 1 == leaf_count {
            leaf.range.end.max(block.range.end)
        } else {
            leaf.range.end
        };
        if outer.callout_is_collapsed && leaf_idx > 0 {
            prev_buf_end = leaf_upper;
            continue;
        }
        let is_final_leaf = leaf_upper == ctx.document.text().end() && !trailing_empty_line;
        let caret_here = !*caret_rendered
            && ctx.caret_buffer >= prev_buf_end
            && (ctx.caret_buffer < leaf_upper || (is_final_leaf && ctx.caret_buffer == leaf_upper));
        let leaf_revealed = !ctx.policy.is_read_only()
            && leaf_touches_reveal(&leaf.range, ctx.document.text(), ctx.reveal);

        match render_semantic_leaf(
            ctx,
            block,
            leaf_idx,
            leaf,
            leaf_count,
            &outer,
            caret_here,
            leaf_revealed,
            caret_rendered,
            &mut overlays,
            &leaf_hunks_map[leaf_idx],
            active_hunk_id,
            inline_diff_mode,
        ) {
            LeafRenderOutcome::Skip => {}
            LeafRenderOutcome::BlankSpacer(el) => {
                block_element = block_element.child(el);
            }
            LeafRenderOutcome::Rendered(el) => {
                collapsed_blank_only = false;
                block_element = block_element.child(el);
            }
        }
        prev_buf_end = leaf_upper;
    }

    let all_hidden_folded = is_live
        && !block.leaves.is_empty()
        && block.leaves.iter().all(|l| {
            matches!(l.kind, LeafKind::Definition | LeafKind::HtmlBlock)
                && l.runs.is_empty()
                && !(!ctx.policy.is_read_only()
                    && leaf_touches_reveal(&l.range, ctx.document.text(), ctx.reveal))
        });
    if all_hidden_folded && block_level_hunks.is_empty() {
        return el().key(root_block_key).w_full().h(0.0).no_scroll_anchor();
    }

    finalize_block_wrapper(
        ctx,
        block,
        root_block_key,
        block_element,
        &outer,
        &block_level_hunks,
        active_hunk_id,
        inline_diff_mode,
        collapsed_blank_only,
        all_blank_leaves,
        inside_expanded_details,
        is_blank_block,
    )
}
