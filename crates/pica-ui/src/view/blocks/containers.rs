//! Block overlays, media/custom/HTML details cards, outermost containers, and review hunk partitioning.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    leaf_islands::*, leaf_render::*, math_wrappers::*, review_media::*, semantic::*, table_code::*,
};

pub(in crate::view) fn persist_block_overlay(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    fold_key: Option<&str>,
    code_wrap: Option<bool>,
    folded: Option<bool>,
) -> bool {
    let Some(fk) = fold_key else {
        return false;
    };
    if !state.is_workspace_session(window_key) {
        return false;
    }
    let Some(doc_rel) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return false;
    };
    state
        .with_window_ctx(window_key, |ctx| {
            let Some(doc) = ctx.workspace.document(doc_id) else {
                return false;
            };
            ctx.window
                .sub
                .sidecar
                .set_block_overlay(
                    crate::sidecar_host::SidecarDocRef {
                        doc_id,
                        doc_rel: &doc_rel,
                        doc,
                    },
                    fk,
                    code_wrap,
                    folded,
                )
                .is_ok()
        })
        .unwrap_or(false)
}

pub(super) fn toggle_doc_block_flag(
    set: &mut std::collections::BTreeSet<(DocumentId, usize)>,
    doc_id: DocumentId,
    block_index: usize,
) {
    let pair = (doc_id, block_index);
    if !set.remove(&pair) {
        set.insert(pair);
    }
}

pub(super) fn focus_block_offset(
    state: &mut WorkbenchState,
    tx: &mut rune::Tx,
    block_index: usize,
    rel_offset: usize,
) {
    let k = WorkbenchState::event_key(tx).to_owned();
    state.route(&k, |w| {
        if let Some(at) = resolve_block_offset(w, block_index, rel_offset) {
            w.select_buffer_range(at..at, false);
        }
    });
    tx.focus(EDITOR_KEY, false);
}

pub(super) fn focus_fixed_offset(
    state: &mut WorkbenchState,
    window_key: &str,
    offset: BufferOffset,
    tx: &mut rune::Tx,
) {
    use crate::state::WindowHost as _;
    let _ = state.route(window_key, |w| {
        w.select_buffer_range(offset..offset, false);
    });
    tx.focus(EDITOR_KEY, false);
}

pub(super) fn make_follow_link_callback() -> crate::custom_syntax::FollowLinkCallback<WorkbenchState>
{
    Rc::new(
        move |s: &mut WorkbenchState, dest: &str, tx: &mut rune::Tx| {
            use crate::state::WindowHost as _;
            s.follow_link(dest, tx);
        },
    )
}

pub(super) fn extract_block_math_body(ctx: &BlockRenderCtx<'_>, leaf: &LeafSnapshot) -> String {
    block_math_body_from_text_runs(&leaf.runs).unwrap_or_else(|| {
        let raw = ctx
            .document
            .text()
            .slice(leaf.content_range.clone())
            .to_string();
        raw.trim()
            .strip_prefix("$$")
            .and_then(|s| s.strip_suffix("$$"))
            .or_else(|| {
                raw.trim()
                    .strip_prefix("\\[")
                    .and_then(|s| s.strip_suffix("\\]"))
            })
            .unwrap_or(raw.as_str())
            .trim()
            .to_owned()
    })
}

pub(super) fn render_media_embed_card(
    ctx: &BlockRenderCtx<'_>,
    embed: &crate::rich_islands::media::MediaEmbed,
    media_cbs: &MediaCallbacks<WorkbenchState>,
) -> (El, bool) {
    let slot = ctx
        .host
        .app
        .islands
        .media
        .snapshot(ctx.doc_rel, &embed.destination);
    let live_drag_w = ctx
        .state
        .window
        .image_resize_preview
        .as_ref()
        .filter(|(did, nr, _)| *did == ctx.id && *nr == embed.node_range)
        .map(|(_, _, w)| *w);
    let card = media_island_view_interactive(
        ctx.doc_rel,
        embed,
        slot.as_ref(),
        ctx.theme,
        ctx.avail_width,
        live_drag_w,
        media_cbs,
    );
    let is_player = matches!(
        slot,
        Some(crate::rich_islands::MediaSlot::PlayerReady { .. })
    );
    (card, is_player)
}

impl BlockRenderCtx<'_> {
    /// A search temporarily reveals its matching block, leaving stored fold
    /// preferences untouched. Ordinary selections do not expand every block.
    pub(super) fn active_find_in(&self, span: &Range<BufferOffset>) -> bool {
        self.find_matches
            .active_range()
            .is_some_and(|hit| hit.start < span.end && span.start < hit.end)
    }
}

pub(super) fn try_render_custom_block(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
) -> Option<El> {
    if !ctx.is_live {
        return None;
    }
    let custom_match = ctx
        .custom_blocks
        .iter()
        .find(|cb| block.index >= cb.start_block_index && block.index <= cb.end_block_index)?;
    let cb_buf_range = BufferOffset::new(custom_match.byte_range.start)
        ..BufferOffset::new(custom_match.byte_range.end);
    let custom_revealed = !ctx.policy.is_read_only()
        && (range_touches_reveal(&cb_buf_range, ctx.reveal)
            || (ctx.caret_buffer >= cb_buf_range.start && ctx.caret_buffer < cb_buf_range.end));
    if custom_revealed || ctx.active_find_in(&cb_buf_range) {
        return None;
    }
    let root_block_key = format!("{}{}", ctx.key_prefix, block_key(ctx.id, block.index));
    if block.index > custom_match.start_block_index {
        return Some(el().key(root_block_key).w_full().h(0.0));
    }
    let doc_id = ctx.id;
    let default_collapsed = custom_match.effective_rule.collapsible.unwrap_or(false)
        && custom_match
            .effective_rule
            .default_collapsed
            .unwrap_or(false);
    let toggled = ctx
        .state
        .window
        .sub
        .toggled_custom_blocks
        .contains(&(doc_id, custom_match.start_block_index));
    let fold_lookup = ctx
        .state
        .window
        .sub
        .sidecar
        .for_document(doc_id)
        .and_then(|s| {
            s.fold_for_range(
                &cb_buf_range,
                &[
                    pica_workspace::FoldBlockKind::CustomFold,
                    pica_workspace::FoldBlockKind::CustomCard,
                    pica_workspace::FoldBlockKind::CustomBlock,
                ],
            )
        });
    let fold_key_owned = fold_lookup.map(|f| f.fold_key.to_owned());
    let is_collapsed = fold_lookup
        .and_then(|f| f.presentation)
        .and_then(|p| p.folded)
        .unwrap_or(default_collapsed ^ toggled);
    let math_ctx = ctx
        .math_enabled
        .then_some((&ctx.host.app.islands.math, ctx.scale));
    let card = crate::custom_syntax::render_custom_block_card_rich::<WorkbenchState>(
        format!(
            "{}custom-syntax-card-{}",
            ctx.key_prefix, custom_match.start_block_index
        ),
        custom_match,
        ctx.compiled_custom_syntax,
        is_collapsed,
        ctx.policy.is_read_only(),
        ctx.avail_width,
        ctx.theme,
        &ctx.sheet,
        math_ctx,
        Some(make_follow_link_callback()),
        ctx.wk.on_action_tx(move |s, k, blk_idx, _| {
            if !persist_block_overlay(
                s,
                k,
                doc_id,
                fold_key_owned.as_deref(),
                None,
                Some(!is_collapsed),
            ) {
                s.with_window_mut(k, |w| {
                    toggle_doc_block_flag(&mut w.sub.toggled_custom_blocks, doc_id, blk_idx);
                });
            }
        }),
        ctx.wk.on_action_tx(focus_fixed_offset),
    );
    Some(col().key(root_block_key).w_full().min_w(0.0).child(card))
}

pub(super) enum DetailsBlockAction {
    Render(El),
    Continue { inside_expanded: bool },
}

pub(super) fn try_render_html_details_block(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
) -> DetailsBlockAction {
    if !ctx.is_live {
        return DetailsBlockAction::Continue {
            inside_expanded: false,
        };
    }
    let Some(details) = ctx
        .html_details_blocks
        .iter()
        .find(|d| block.index >= d.start_block_index && block.index <= d.end_block_index)
    else {
        return DetailsBlockAction::Continue {
            inside_expanded: false,
        };
    };
    let root_block_key = format!("{}{}", ctx.key_prefix, block_key(ctx.id, block.index));
    let toggled = ctx
        .state
        .window
        .sub
        .toggled_details_blocks
        .contains(&(ctx.id, details.start_block_index));
    let full_range =
        BufferOffset::new(details.byte_range.start)..BufferOffset::new(details.byte_range.end);
    let expanded = (details.default_open ^ toggled) || ctx.active_find_in(&full_range);
    let range_revealed = |range: &Range<BufferOffset>| -> bool {
        ctx.active_find_in(range)
            || (!ctx.policy.is_read_only()
                && (range_touches_reveal(range, ctx.reveal) || range.contains(&ctx.caret_buffer)))
    };

    if !details.is_multi_block() {
        if !range_revealed(&full_range) {
            let card = render_html_details_card(ctx, details, expanded);
            return DetailsBlockAction::Render(
                col()
                    .key(root_block_key)
                    .w_full()
                    .min_w(0.0)
                    .py(4.0)
                    .child(card),
            );
        }
    } else if block.index == details.start_block_index {
        let open_range = BufferOffset::new(details.opener_byte_range.start)
            ..BufferOffset::new(details.opener_byte_range.end);
        if !range_revealed(&open_range) {
            let card = render_html_details_card(ctx, details, expanded);
            return DetailsBlockAction::Render(
                col()
                    .key(root_block_key)
                    .w_full()
                    .min_w(0.0)
                    .pt(4.0)
                    .pb(if expanded { 2.0 } else { 4.0 })
                    .child(card),
            );
        }
    } else if block.index == details.end_block_index {
        let close_range = BufferOffset::new(details.closer_byte_range.start)
            ..BufferOffset::new(details.closer_byte_range.end);
        if !range_revealed(&close_range) {
            return DetailsBlockAction::Render(
                el().key(root_block_key).w_full().h(0.0).no_scroll_anchor(),
            );
        }
    } else {
        if !expanded && !range_revealed(&block.range) {
            return DetailsBlockAction::Render(
                el().key(root_block_key).w_full().h(0.0).no_scroll_anchor(),
            );
        }
        return DetailsBlockAction::Continue {
            inside_expanded: true,
        };
    }

    DetailsBlockAction::Continue {
        inside_expanded: false,
    }
}

pub(super) struct OutermostBlockContainer {
    pub(super) callout_kind: Option<String>,
    pub(super) callout_fold: Option<bool>,
    pub(super) callout_fold_key: Option<String>,
    pub(super) callout_is_collapsed: bool,
    pub(super) is_quote: bool,
}

impl OutermostBlockContainer {
    pub(super) fn skip_outermost(&self) -> bool {
        self.callout_kind.is_some() || self.is_quote
    }
}

pub(super) fn detect_outermost_container(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
) -> OutermostBlockContainer {
    let block_callout: Option<(String, Range<BufferOffset>, Option<bool>)> =
        if ctx.is_live && !block.leaves.is_empty() {
            let first = match block.leaves[0].containers.first() {
                Some(Container::Callout { kind, range, fold }) => {
                    Some((kind.clone(), range.clone(), *fold))
                }
                _ => None,
            };
            first.filter(|(kind, range, _)| {
                block.leaves.iter().all(|l| {
                    matches!(
                        l.containers.first(),
                        Some(Container::Callout { kind: k, range: r, .. })
                            if k == kind && r == range
                    )
                })
            })
        } else {
            None
        };
    let callout_kind = block_callout.as_ref().map(|(kind, _, _)| kind.clone());
    let callout_fold = block_callout.as_ref().and_then(|(_, _, fold)| *fold);
    let callout_lookup = block_callout.as_ref().and_then(|(_, range, _)| {
        ctx.state
            .window
            .sub
            .sidecar
            .for_document(ctx.id)
            .and_then(|s| s.fold_for_range(range, &[pica_workspace::FoldBlockKind::Callout]))
    });
    let callout_fold_key = callout_lookup.map(|f| f.fold_key.to_owned());
    let persisted_callout_fold = callout_lookup
        .and_then(|f| f.presentation)
        .and_then(|p| p.folded);
    let is_quote = ctx.is_live
        && callout_kind.is_none()
        && !block.leaves.is_empty()
        && block
            .leaves
            .iter()
            .all(|l| matches!(l.containers.first(), Some(Container::Quote)));
    let callout_body_touched = (callout_fold.is_some() || persisted_callout_fold.is_some())
        && block.leaves.iter().skip(1).any(|l| {
            ctx.active_find_in(&l.range)
                || (!ctx.policy.is_read_only()
                    && (leaf_touches_reveal(&l.range, ctx.document.text(), ctx.reveal)
                        || l.range.contains(&ctx.caret_buffer)))
        });
    let callout_is_collapsed = if let Some(default_collapsed) = callout_fold {
        let toggled = ctx
            .state
            .window
            .sub
            .toggled_callouts
            .contains(&(ctx.id, block.index));
        persisted_callout_fold.unwrap_or(default_collapsed ^ toggled) && !callout_body_touched
    } else {
        persisted_callout_fold.unwrap_or(false) && !callout_body_touched
    };
    OutermostBlockContainer {
        callout_kind,
        callout_fold,
        callout_fold_key,
        callout_is_collapsed,
        is_quote,
    }
}

pub(super) fn render_oversized_block_notice(
    ctx: &BlockRenderCtx<'_>,
    block_index: usize,
    total_bytes: usize,
) -> El {
    let theme = ctx.theme;
    let kb = total_bytes.div_ceil(1024);
    let notice = crate::i18n::tr_fmt!("editor.oversized_block_notice", kb => kb);
    row()
        .key(format!("{}oversized-notice-{block_index}", ctx.key_prefix))
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(5.0)
        .radius(6.0)
        .fill(theme.warning.alpha(if theme.dark { 0.12 } else { 0.09 }))
        .border(
            1.0,
            theme.warning.alpha(if theme.dark { 0.28 } else { 0.24 }),
        )
        .child(
            text(notice)
                .w_full()
                .min_w(0.0)
                .font(theme.caption)
                .color(theme.warning)
                .wrap_anywhere(),
        )
}

pub(super) type PartitionedHunks<'a> = (
    Vec<Vec<&'a crate::agent_inline_review::InlineHunkSnapshot>>,
    Vec<&'a crate::agent_inline_review::InlineHunkSnapshot>,
);

pub(super) fn partition_block_hunks<'a>(
    ctx: &BlockRenderCtx<'a>,
    block: &BlockSnapshot,
) -> PartitionedHunks<'a> {
    let leaf_count = block.leaves.len();
    let mut leaf_hunks_map = vec![Vec::new(); leaf_count];
    let mut block_level_hunks = Vec::new();
    if ctx.inline_hunks.is_empty() {
        return (leaf_hunks_map, block_level_hunks);
    }
    for h in ctx.inline_hunks {
        if hunk_anchor_block(ctx.document, h) != block.index {
            continue;
        }
        if leaf_count > 1
            && let Some(leaf_pos) = block.leaves.iter().position(|leaf| {
                matches!(
                    leaf.kind,
                    LeafKind::Paragraph | LeafKind::Heading { .. } | LeafKind::HtmlBlock
                ) && if h.range.is_empty() {
                    h.range.start >= leaf.range.start && h.range.start <= leaf.range.end
                } else {
                    h.range.start >= leaf.range.start && h.range.end <= leaf.range.end
                }
            })
        {
            leaf_hunks_map[leaf_pos].push(h);
            continue;
        }
        block_level_hunks.push(h);
    }
    (leaf_hunks_map, block_level_hunks)
}
