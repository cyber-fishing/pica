//! Block-level memoization engine and non-virtualized semantic document body.

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{canvas::*, chrome::*, margin_rail::*, popovers::*, virtualized::*};

/// Shared block-level memoization engine used by both [`virtualized_document`]
/// and [`semantic_document`], ensuring 100% identical bypass rules and cache
/// invalidation keys across virtualized and non-virtualized documents.
#[allow(clippy::too_many_arguments)]
pub(super) fn memoized_block_row(
    host: &WorkbenchState,
    window: &crate::state::WindowState,
    document: &pica_editor::DocumentSession,
    id: DocumentId,
    block_index: usize,
    block_range: &Range<BufferOffset>,
    policy: ProjectionPolicy,
    reveal: &[Range<BufferOffset>],
    shared: &SharedDocMeta,
    scale: f32,
    is_oversized: bool,
    caret_in_block: bool,
    memo_id: impl FnOnce() -> String,
    build: impl FnOnce(bool) -> El,
) -> El {
    let revealed_in_block = range_touches_reveal(block_range, reveal);
    let selected_in_block = !shared.selection_buffer.is_empty()
        && shared.selection_buffer.start < block_range.end
        && shared.selection_buffer.end > block_range.start;
    let table_menu_in_block = window
        .sub
        .table_menu
        .table_range
        .as_ref()
        .is_some_and(|r| r.start < block_range.end && r.end > block_range.start);
    let may_have_media = shared.note_media_enabled
        && crate::rich_islands::media::slice_may_contain_media(document.text(), block_range);
    let is_glossary_block = shared.glossary.glossary_block_at(block_index).is_some();
    let is_custom_block = shared
        .custom_blocks
        .iter()
        .any(|cb| block_index >= cb.start_block_index && block_index <= cb.end_block_index);
    let is_html_details_block = shared
        .html_details_blocks
        .iter()
        .any(|d| block_index >= d.start_block_index && block_index <= d.end_block_index);
    let is_hidden_in_section = shared.collapsed_sections.is_block_hidden(block_index);
    if is_oversized
        || caret_in_block
        || revealed_in_block
        || selected_in_block
        || table_menu_in_block
        || may_have_media
        || is_glossary_block
        || is_custom_block
        || is_html_details_block
        || is_hidden_in_section
    {
        return build(false);
    }

    let block_raw = document.text().slice(block_range.clone());
    let block_bytes = block_raw.as_bytes();
    let block_hash = fast_hash_bytes(block_bytes);
    let kind = document.syntax().top_level_kind(block_index);
    let has_math = shared.math_enabled
        && (matches!(kind, Some(pica_markdown::SyntaxKind::MathBlock))
            || block_bytes.contains(&b'$')
            || block_bytes.windows(2).any(|w| w == b"\\(" || w == b"\\["));
    let is_callout_toggled = matches!(
        kind,
        Some(pica_markdown::SyntaxKind::Callout | pica_markdown::SyntaxKind::BlockQuote)
    ) && window.sub.toggled_callouts.contains(&(id, block_index));
    let is_code_block = matches!(
        kind,
        Some(
            pica_markdown::SyntaxKind::FencedCodeBlock
                | pica_markdown::SyntaxKind::IndentedCodeBlock
        )
    );
    let is_container_kind = matches!(
        kind,
        Some(
            pica_markdown::SyntaxKind::BlockQuote
                | pica_markdown::SyntaxKind::Callout
                | pica_markdown::SyntaxKind::List
                | pica_markdown::SyntaxKind::FootnoteDefinition
        )
    );
    let has_nested_fence =
        is_container_kind && (block_raw.contains("```") || block_raw.contains("~~~"));
    let has_nested_code = has_nested_fence
        || (is_container_kind && (block_raw.contains("    ") || block_bytes.contains(&b'\t')));
    let has_code =
        (shared.highlight_enabled || shared.mermaid_enabled) && (is_code_block || has_nested_fence);
    let is_table = matches!(kind, Some(pica_markdown::SyntaxKind::Table))
        || (is_container_kind && block_bytes.contains(&b'|'));
    let diag_count = if window.sub.problems.active_doc_id() == Some(id) {
        window
            .sub
            .problems
            .active_rows()
            .iter()
            .filter(|r| {
                r.diagnostic.span.start < block_range.end
                    && r.diagnostic.span.end > block_range.start
            })
            .count()
    } else {
        0
    };
    // Only the two affected rows need new highlights when stepping between hits.
    let find_sig = shared
        .find_matches
        .paint_ranges(block_range)
        .fold(None, |hash, (r, active)| {
            let h = hash.unwrap_or(0xcbf2_9ce4_8422_2325_u64);
            let hit = (r.start.get() as u64)
                .wrapping_shl(16)
                .wrapping_add(r.end.get() as u64)
                ^ if active { 0x9e37_79b9_7f4a_7c15 } else { 0 };
            Some((h ^ hit).wrapping_mul(0x0100_0000_01b3))
        });
    let text_may_have_rich = |s: &str| {
        let b = s.as_bytes();
        b.contains(&b'$')
            || b.windows(2).any(|w| w == b"\\(" || w == b"\\[")
            || s.contains("```")
            || s.contains("~~~")
    };
    let mut review_hash: Option<u64> = None;
    let mut mix_review = |val: u64| {
        let acc = review_hash.unwrap_or(0xcbf2_9ce4_8422_2325_u64);
        review_hash = Some((acc ^ val).wrapping_mul(0x0100_0000_01b3));
    };
    let mut review_has_rich = false;
    for r in &shared.agent_ranges {
        if r.start < block_range.end && r.end > block_range.start {
            let rel_s = r.start.get().saturating_sub(block_range.start.get()) as u64;
            let rel_e = r.end.get().saturating_sub(block_range.start.get()) as u64;
            mix_review(rel_s.wrapping_shl(20) ^ rel_e ^ 0x1001);
        }
    }
    let active_hunk_id = host.app.inline_review.active_hunk_id();
    for h in &shared.inline_hunks {
        let touches = range_anchor_block(document, &h.range) == block_index
            || if h.range.is_empty() {
                h.range.start >= block_range.start && h.range.start <= block_range.end
            } else {
                h.range.start < block_range.end && h.range.end > block_range.start
            };
        if touches {
            let target = crate::agent_inline_review::ReviewNavTarget::Hunk(h.id);
            mix_review(h.id ^ 0x2002);
            mix_review(h.range.start.get() as u64);
            mix_review(h.range.end.get() as u64);
            mix_review(fast_hash_bytes(h.before_text.as_bytes()));
            mix_review(fast_hash_bytes(h.after_text.as_bytes()));
            mix_review(u64::from(active_hunk_id == Some(h.id)));
            mix_review(u64::from(shared.diff_mode_tag));
            mix_review(host.app.inline_review.target_view_sig(target));
            review_has_rich |=
                text_may_have_rich(&h.before_text) || text_may_have_rich(&h.after_text);
        }
    }
    for c in &shared.inline_conflicts {
        if range_anchor_block(document, &c.range) == block_index {
            let target = crate::agent_inline_review::ReviewNavTarget::Conflict(c.id);
            mix_review(c.id ^ 0x3003);
            mix_review(c.range.start.get() as u64);
            mix_review(c.range.end.get() as u64);
            mix_review(c.variants.len() as u64);
            mix_review(host.app.inline_review.target_view_sig(target));
            review_has_rich |= text_may_have_rich(&c.ours_text)
                || c.variants.iter().any(|v| text_may_have_rich(&v.text));
        }
    }
    let active_prop_target = host.app.inline_review.active_proposal_target();
    for p in &shared.inline_proposals {
        if range_anchor_block(document, &p.range) == block_index {
            let target = crate::agent_inline_review::ReviewNavTarget::ProposalEdit {
                proposal_id: p.proposal_id,
                edit_index: p.edit_index,
            };
            mix_review(p.proposal_id ^ ((p.edit_index as u64) << 32) ^ 0x4004);
            mix_review(p.range.start.get() as u64);
            mix_review(p.range.end.get() as u64);
            mix_review(fast_hash_bytes(p.before_text.as_bytes()));
            mix_review(fast_hash_bytes(p.after_text.as_bytes()));
            mix_review(u64::from(active_prop_target == Some(target)));
            mix_review(u64::from(shared.diff_mode_tag));
            mix_review(host.app.inline_review.target_view_sig(target));
            review_has_rich |=
                text_may_have_rich(&p.block_before) || text_may_have_rich(&p.block_after);
        }
    }
    let has_agent_overlap = review_hash.is_some();
    let block_review_sig = review_hash.map(|h| {
        (
            h,
            review_has_rich.then_some((
                shared.math_epoch,
                shared.mermaid_epoch,
                shared.highlight_epoch,
            )),
        )
    });
    // Only blocks whose callbacks or overlays capture absolute buffer
    // offsets depend on `block_range.start`; ordinary paragraphs, headings,
    // inline/block math, quotes, callouts, and lists resolve offsets at
    // click time and remain 100% cache-hit across edits in earlier blocks.
    let has_comment_overlap = shared
        .comment_highlights
        .iter()
        .any(|c| c.range.start < block_range.end && c.range.end > block_range.start);
    let offset_dep = (is_table
        || is_code_block
        || diag_count > 0
        || find_sig.is_some()
        || has_agent_overlap
        || has_comment_overlap)
        .then_some(block_range.start.get());
    let copied_start = window
        .copied_code_block
        .and_then(|(doc_id, revision, start, _)| {
            (doc_id == id && revision == document.revision() && block_range.contains(&start))
                .then_some(start.get())
        });
    let code_lang_open_here = is_code_block
        && window
            .sub
            .code_lang_popover
            .as_ref()
            .is_some_and(|p| p.doc_id == id && p.block_index == block_index);
    let is_live = policy.is_rendered();
    let is_read_only = policy.is_read_only();
    let (prev_is_first, prev_mb) = shared.sheet.preceding_block_margin_bottom(
        document.syntax(),
        document.text(),
        block_index,
        policy,
        shared.frontmatter.is_some(),
        shared.typography.paragraph_spacing.max(0.0),
    );
    let spell_sig = if window.composition_doc().is_some() {
        0
    } else {
        window
            .sub
            .spell
            .block_signature(id, document.revision(), block_index)
    };
    let width_bucket = (shared.avail_width / 16.0).round() as i32;
    let source_start_row =
        (!is_live).then(|| document.text().offset_to_point(block_range.start).row);
    let heading_fold_sig = shared.collapsed_sections.heading_memo_sig(block_index);
    let block_bookmark_sig = if shared.resolved_bookmarks.is_empty() {
        None
    } else {
        let mut bh = None;
        for bm in shared.resolved_bookmarks.iter() {
            if bm.byte_offset >= block_range.start.get() && bm.byte_offset < block_range.end.get() {
                let acc = bh.unwrap_or(0xcbf2_9ce4_8422_2325_u64);
                bh = Some((acc ^ (bm.line as u64)).wrapping_mul(0x0100_0000_01b3));
            }
        }
        bh
    };
    let id_key = memo_id();
    let memo_ver = (
        // Inner block/leaf/gutter keys and click-offset resolvers embed `block_index`,
        // and RawSource gutters embed the 1-based starting line number. Including both
        // prevents shifted blocks from reusing stale inner keys or gutter numbers after
        // structural Enter/Backspace edits while staying 100% cache-hit on intra-block typing.
        // These controls retain the originating revision for guarded edits.
        // Plain text and other islands remain reusable across revisions.
        (
            block_index,
            source_start_row,
            offset_dep,
            (is_table
                || is_code_block
                || has_nested_code
                || matches!(kind, Some(pica_markdown::SyntaxKind::Callout)))
            .then(|| document.revision().get()),
        ),
        block_hash,
        document.syntax().reference_epoch(),
        (
            is_live,
            is_read_only,
            shared.table_ops_enabled,
            block_index == 0 && shared.frontmatter.is_some(),
            (
                object_inspector_visible(window),
                crate::workbench_chrome::actions::focused(window),
            ),
            copied_start,
            code_lang_open_here,
            is_callout_toggled,
            heading_fold_sig,
            block_bookmark_sig,
            matches!(kind, Some(pica_markdown::SyntaxKind::Heading)).then_some((
                shared.typography.heading_badge,
                shared.page_rail.rail_visible,
            )),
        ),
        (
            shared.theme_epoch,
            window.syntax_studio.is_open(),
            window.syntax_studio.preview_dark,
            window.syntax_studio.comparing,
            window
                .syntax_studio
                .is_open()
                .then_some(&window.syntax_studio.selection),
        ),
        has_math.then_some((shared.math_epoch, shared.math_num_sig)),
        has_code.then(|| {
            (
                shared.highlight_epoch,
                shared.mermaid_epoch,
                window
                    .sub
                    .mermaid_zoom
                    .interaction_epoch(id, block_range.start.get()..block_range.end.get()),
            )
        }),
        (
            shared.glossary_sig,
            shared.custom_syntax_sig,
            is_table.then_some(shared.sidecar_tables_sig),
            (is_code_block || is_container_kind).then_some(shared.sidecar_blocks_sig),
            has_comment_overlap.then_some(shared.sidecar_comments_sig),
        ),
        (diag_count, spell_sig),
        find_sig,
        block_review_sig,
        (
            scale.to_bits(),
            width_bucket,
            // Crossing the fit threshold changes the table's scroll container.
            is_table.then(|| {
                (
                    shared.avail_width.to_bits(),
                    window.last_window_size.map(|[_, h]| h.to_bits()),
                )
            }),
            prev_is_first,
            prev_mb.to_bits(),
        ),
    );
    memo(&id_key, memo_ver, || build(true))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn semantic_document(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    is_focused_pane: bool,
    key_prefix: &str,
    snapshot: &DocumentSnapshot,
    reveal: &[Range<BufferOffset>],
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let Some((document, pane, pane_id)) = state.document_and_pane_in_slot(pane_slot, id) else {
        return text("Document unavailable").color(theme.error);
    };
    let shared = SharedDocMeta::build(
        host,
        state,
        id,
        pane_slot,
        document,
        pane,
        snapshot.policy,
        reveal,
    );
    let wk = WinKey::new(window_key);
    let ctx = BlockRenderCtx::from_shared(
        host,
        state,
        &wk,
        id,
        pane_id,
        document,
        pane,
        is_focused_pane,
        key_prefix,
        snapshot.policy,
        reveal,
        theme,
        scale,
        &shared,
    );

    let mut caret_rendered = false;
    let mut prev_buf_end = BufferOffset::ZERO;
    let mut blocks = col()
        .key(format!("{key_prefix}document-blocks-col"))
        .w_full()
        .motion(rune::Spring::NONE)
        .instant_changes();

    if let Some(model) = &shared.frontmatter {
        let card = build_frontmatter_card(
            state.window,
            (id, pane_id),
            document.revision(),
            model,
            key_prefix,
            is_focused_pane && !snapshot.policy.is_read_only(),
            theme,
        );
        blocks = blocks.child(pad_for_margin_rail(
            format!("{key_prefix}rail-pad-frontmatter"),
            shared.page_rail,
            col()
                .key(format!("{key_prefix}document-frontmatter-card"))
                .motion(rune::Spring::NONE)
                .instant_changes()
                .no_scroll_anchor()
                .w_full()
                .pb(shared.typography.paragraph_spacing.max(0.0))
                .child(card),
            true,
        ));
    }

    state
        .window
        .virtual_height_table
        .borrow_mut()
        .sync_doc_ids_with_text(id, document.syntax(), document.text());
    let doc_end = document.text().end();
    let is_live = snapshot.policy.is_rendered();
    let trailing_empty_line =
        crate::document::has_trailing_empty_line(document.text(), snapshot.policy);
    for block in &snapshot.blocks {
        let block_upper = block
            .leaves
            .last()
            .map_or(block.range.end, |l| l.range.end.max(block.range.end));
        let is_final_block = block_upper == doc_end && !trailing_empty_line;
        let caret_in_block = !caret_rendered
            && shared.caret_buffer >= prev_buf_end
            && (shared.caret_buffer < block_upper
                || (is_final_block && shared.caret_buffer == block_upper));
        let cur_prev = prev_buf_end;
        let stable_id = state
            .window
            .virtual_height_table
            .borrow()
            .stable_id(id, block.index);
        let is_blank_block = document.syntax().top_level_kind(block.index)
            == Some(pica_markdown::SyntaxKind::BlankLines);
        let block_el = memoized_block_row(
            host,
            state.window,
            document,
            id,
            block.index,
            &block.range,
            snapshot.policy,
            reveal,
            &shared,
            scale,
            block.oversized_bytes.is_some(),
            caret_in_block,
            || format!("{key_prefix}mblk-{}-s{stable_id}", document_key(id)),
            |is_memoized| {
                let inner = if is_memoized {
                    let mut dummy_caret = false;
                    render_semantic_block(&ctx, block, cur_prev, &mut dummy_caret, None)
                } else {
                    render_semantic_block(
                        &ctx,
                        block,
                        cur_prev,
                        &mut caret_rendered,
                        if is_focused_pane {
                            Some(overlays)
                        } else {
                            None
                        },
                    )
                };
                let mut wrapper = col()
                    .w_full()
                    .motion(rune::Spring::NONE)
                    .instant_changes()
                    .child(inner);
                if !is_memoized {
                    wrapper = wrapper.key(format!(
                        "{key_prefix}mblk-{}-s{stable_id}",
                        document_key(id)
                    ));
                }
                if is_blank_block {
                    wrapper.no_scroll_anchor()
                } else {
                    wrapper
                }
            },
        );
        let block_el = wrap_block_with_margin_rail(
            &wk,
            key_prefix,
            document,
            block.index,
            stable_id,
            &block.range,
            snapshot.policy,
            &shared,
            theme,
            caret_in_block,
            block_el,
        );
        prev_buf_end = block_upper;
        blocks = blocks.child(block_el);
    }

    if (!snapshot.policy.is_read_only() && !caret_rendered) || trailing_empty_line {
        let trailing_caret = if !caret_rendered {
            ctx.caret.clone()
        } else {
            CaretDisplay::Hidden
        };
        let trailing_preedit = (!caret_rendered).then_some(ctx.preedit).flatten();
        let source_line_number =
            (!is_live).then(|| document.text().offset_to_point(doc_end).row as usize + 1);
        blocks = blocks.child(pad_for_margin_rail(
            format!("{key_prefix}rail-pad-trailing"),
            shared.page_rail,
            trailing_caret_element(
                key_prefix,
                trailing_preedit,
                trailing_caret,
                snapshot.policy,
                theme,
                &ctx.sheet,
                source_line_number,
            ),
            true,
        ));
    }
    blocks
}
