//! Inline Agent review diffs, hunk anchoring, and media resize/interaction callbacks.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    containers::*, leaf_islands::*, leaf_render::*, math_wrappers::*, semantic::*, table_code::*,
};

/// Resolves the single canonical top-level block index that owns an inline
/// Agent review hunk or merge conflict, skipping leading `BlankLines`.
pub(crate) fn range_anchor_block(
    doc: &pica_editor::DocumentSession,
    range: &Range<BufferOffset>,
) -> usize {
    let syntax = doc.syntax();
    let count = syntax.top_level_count();
    if count == 0 {
        return 0;
    }
    let mut idx = syntax
        .top_level_index_at(range.start)
        .unwrap_or_else(|| count.saturating_sub(1));
    while idx + 1 < count
        && syntax.top_level_kind(idx) == Some(pica_markdown::SyntaxKind::BlankLines)
        && syntax
            .top_level_range(idx)
            .is_some_and(|r| r.end < range.end)
    {
        idx += 1;
    }
    idx
}

pub(in crate::view) fn hunk_anchor_block(
    doc: &pica_editor::DocumentSession,
    hunk: &crate::agent_inline_review::InlineHunkSnapshot,
) -> usize {
    range_anchor_block(doc, &hunk.range)
}

fn diff_char_counts(ops: &[crate::agent_inline_review::DiffOp]) -> (usize, usize) {
    let (mut adds, mut dels) = (0usize, 0usize);
    for op in ops {
        match op {
            crate::agent_inline_review::DiffOp::Equal(_) => {}
            crate::agent_inline_review::DiffOp::Insert(s) => {
                adds += s.chars().filter(|c| !c.is_whitespace()).count();
            }
            crate::agent_inline_review::DiffOp::Delete(s) => {
                dels += s.chars().filter(|c| !c.is_whitespace()).count();
            }
        }
    }
    (adds, dels)
}

/// Renders the `Before` side of a hunk with soft terracotta strikethrough on
/// deleted/replaced spans (no pill badges, no nested box border).
fn render_before_prose_el(
    ops: &[crate::agent_inline_review::DiffOp],
    style: crate::diff_ui::EditorialDiffStyle,
    sparse_only: bool,
) -> Option<El> {
    let mut body = String::new();
    let mut spans = Vec::new();
    let mut strikes = Vec::new();
    let mut highlights = Vec::new();

    if sparse_only {
        for op in ops {
            if let crate::agent_inline_review::DiffOp::Delete(s) = op {
                let piece = s.trim();
                if piece.is_empty() {
                    continue;
                }
                if !body.is_empty() {
                    let sep_start = body.len();
                    body.push_str("  ·  ");
                    spans.push(Span::new(sep_start, body.len()).color(style.equal_color));
                }
                let start = body.len();
                body.push_str(piece);
                let end = body.len();
                spans.push(Span::new(start, end).color(style.del_color));
                strikes.push((start, end, Some(style.del_strike_color)));
                highlights.push((start..end, style.del_bg));
            }
        }
        if body.is_empty() {
            return None;
        }
    } else {
        for op in ops {
            match op {
                crate::agent_inline_review::DiffOp::Equal(s) => {
                    let start = body.len();
                    body.push_str(s);
                    spans.push(Span::new(start, body.len()).color(style.equal_color));
                }
                crate::agent_inline_review::DiffOp::Delete(s) => {
                    let start = body.len();
                    body.push_str(s);
                    let end = body.len();
                    if end > start {
                        spans.push(Span::new(start, end).color(style.del_color));
                        strikes.push((start, end, Some(style.del_strike_color)));
                        highlights.push((start..end, style.del_bg));
                    }
                }
                crate::agent_inline_review::DiffOp::Insert(_) => {}
            }
        }
        if body.is_empty() {
            body.push_str(style.empty_placeholder);
        }
    }

    let mut t = text(body)
        .w_full()
        .min_w(0.0)
        .font(style.inline_font)
        .color(style.equal_color)
        .wrap_anywhere()
        .spans(spans)
        .strikes(strikes);
    for (range, bg) in highlights {
        t = t.text_highlight(rune::TextHighlight::new(range, bg));
    }
    Some(t)
}

/// Builds a clean top/bottom (`上下对照`) pre-edit section directly above the
/// live `block_el` (showing the full un-interleaved original text with deleted
/// spans gently highlighted, separated from the live `After` block by a hairline).
/// Returns `None` for pure insertions so nothing extra clutters the document.
fn join_hunk_texts(hunks: &[&crate::agent_inline_review::InlineHunkSnapshot]) -> (String, String) {
    let mut before_all = String::new();
    let mut after_all = String::new();
    for h in hunks {
        if !before_all.is_empty() && !h.before_text.is_empty() {
            before_all.push('\n');
        }
        before_all.push_str(h.before_text.trim());
        if !after_all.is_empty() && !h.after_text.is_empty() {
            after_all.push('\n');
        }
        after_all.push_str(h.after_text.trim());
    }
    (before_all, after_all)
}

fn build_open_deleted_strip(
    ctx: &BlockRenderCtx<'_>,
    first_id: u64,
    before_md: &str,
    after_md: &str,
    ops: &[crate::agent_inline_review::DiffOp],
    source_mode: bool,
    theme: WorkbenchTheme,
) -> Option<El> {
    let has_deletions = ops.iter().any(|op| {
        matches!(
            op,
            crate::agent_inline_review::DiffOp::Delete(s) if !s.trim().is_empty()
        )
    });
    if !has_deletions {
        return None;
    }
    let key_prefix = ctx.key_prefix;
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    let body = if source_mode {
        render_before_prose_el(ops, style, false)?
    } else {
        let env = super::visual_diff_islands::VisualDiffEnv {
            host: ctx.host,
            sheet: &ctx.sheet,
            theme,
            scale: ctx.scale,
            avail_width: ctx.avail_width,
            key_prefix,
        };
        super::visual_diff::render_visual_side_blocks(
            &env,
            &format!("{key_prefix}review-hunk-b-{first_id}"),
            before_md,
            after_md,
            super::visual_diff_islands::DiffSide::Before,
            (ctx.avail_width - 28.0).max(200.0),
            style,
        )
    };
    Some(
        col()
            .key(format!("{key_prefix}agent-hunk-diff-{first_id}"))
            .w_full()
            .min_w(0.0)
            .pb(6.0)
            .gap(4.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.32))
            .child(
                row()
                    .items_center()
                    .gap(5.0)
                    .child(
                        text("−")
                            .font(theme.detail.mono())
                            .color(theme.error.alpha(0.75))
                            .shrink_by(0.0),
                    )
                    .child(
                        text(crate::i18n::tr("review.inline_before_label"))
                            .font(theme.micro)
                            .color(theme.muted)
                            .truncate()
                            .min_w(0.0),
                    ),
            )
            .child(body),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_open_split_comparison(
    ctx: &BlockRenderCtx<'_>,
    first_id: u64,
    before_md: &str,
    after_md: &str,
    ops: &[crate::agent_inline_review::DiffOp],
    source_mode: bool,
    block_el: El,
    theme: WorkbenchTheme,
) -> El {
    let key_prefix = ctx.key_prefix;
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    let before_el = if before_md.trim().is_empty() {
        text("—").font(style.split_font).color(theme.muted)
    } else if source_mode {
        render_before_prose_el(ops, style, false)
            .unwrap_or_else(|| text("—").font(style.split_font).color(theme.muted))
    } else {
        let env = super::visual_diff_islands::VisualDiffEnv {
            host: ctx.host,
            sheet: &ctx.sheet,
            theme,
            scale: ctx.scale,
            avail_width: ctx.avail_width,
            key_prefix,
        };
        super::visual_diff::render_visual_side_blocks(
            &env,
            &format!("{key_prefix}review-hunk-s-{first_id}"),
            before_md,
            after_md,
            super::visual_diff_islands::DiffSide::Before,
            ((ctx.avail_width - 48.0) * 0.5).max(180.0),
            style,
        )
    };
    let left_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .pr(14.0)
        .gap(4.0)
        .child(
            text(crate::i18n::tr("review.inline_before_label"))
                .font(theme.micro)
                .color(theme.muted)
                .truncate()
                .min_w(0.0),
        )
        .child(before_el);
    let right_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .pl(14.0)
        .gap(4.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.42))
        .child(
            text(crate::i18n::tr("review.inline_after_label"))
                .font(theme.micro)
                .color(theme.muted)
                .truncate()
                .min_w(0.0),
        )
        .child(block_el);
    row()
        .key(format!("{key_prefix}agent-hunk-split-{first_id}"))
        .w_full()
        .min_w(0.0)
        .items_start()
        .pt(2.0)
        .child(left_col)
        .child(right_col)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn wrap_block_with_inline_review(
    ctx: &BlockRenderCtx<'_>,
    block_el: El,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    is_active: bool,
    is_read_only: bool,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    theme: WorkbenchTheme,
) -> El {
    let key_prefix = ctx.key_prefix;
    let first_id = hunks[0].id;
    let nav_target = crate::agent_inline_review::ReviewNavTarget::Hunk(first_id);
    let source_mode = ctx.host.app.inline_review.is_source_mode(nav_target);
    let ids_keep: Vec<u64> = hunks.iter().map(|h| h.id).collect();
    let ids_revert = ids_keep.clone();
    let client_name =
        pica_workbench::review_engine::AgentAttribution::from_client(&hunks[0].client).display_name;
    let badge_text = if hunks.len() == 1 {
        client_name
    } else {
        crate::i18n::tr_fmt!("review.inline_edits_badge", client => client_name, count => hunks.len())
    };
    let undo_label = crate::i18n::tr("review.inline_undo");
    let keep_label = crate::i18n::tr("review.inline_keep");
    let (before_md, after_md) = join_hunk_texts(hunks);
    let ops = if mode == crate::agent_inline_review::InlineDiffViewMode::Clean {
        Vec::new()
    } else {
        crate::agent_inline_review::diff_editorial_tokens(&before_md, &after_md)
    };
    let (adds, dels) = diff_char_counts(&ops);
    let toggle_label = crate::i18n::tr(if source_mode {
        "review.view_rendered"
    } else {
        "review.view_source"
    });

    let mut meta = row()
        .min_w(0.0)
        .shrink()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(text(badge_text).font(theme.caption).color(if is_active {
            theme.ink
        } else {
            theme.muted
        }));
    for stat in crate::diff_ui::diff_stat_badges(adds, dels, theme) {
        meta = meta.child(stat);
    }

    let header = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(meta)
        .child(
            row()
                .min_w(0.0)
                .shrink()
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .child(
                    crate::ui_kit::action_chip_tx(
                        format!("{key_prefix}agent-hunk-view-toggle-{first_id}"),
                        toggle_label,
                        crate::ui_kit::Tone::Subtle,
                        source_mode,
                        false,
                        theme,
                        move |s: &mut WorkbenchState, _| {
                            crate::workbench_host::inline_review_toggle_source_mode(s, nav_target);
                        },
                    )
                    .h(20.0)
                    .preserve_focus_on_press(true),
                )
                .child(
                    crate::ui_kit::action_chip_tx(
                        format!("{key_prefix}agent-hunk-revert-{first_id}"),
                        undo_label,
                        crate::ui_kit::Tone::Danger,
                        false,
                        is_read_only,
                        theme,
                        move |s: &mut WorkbenchState, _tx| {
                            let _ =
                                crate::workbench_host::inline_review_revert_hunks(s, &ids_revert);
                        },
                    )
                    .h(20.0)
                    .preserve_focus_on_press(true),
                )
                .child(
                    crate::ui_kit::action_chip_tx(
                        format!("{key_prefix}agent-hunk-keep-{first_id}"),
                        keep_label,
                        crate::ui_kit::Tone::Subtle,
                        true,
                        false,
                        theme,
                        move |s: &mut WorkbenchState, _tx| {
                            crate::workbench_host::inline_review_keep_hunks(s, &ids_keep);
                        },
                    )
                    .h(20.0)
                    .preserve_focus_on_press(true),
                ),
        );

    let rail_color = if is_active {
        theme.accent.alpha(if theme.dark { 0.85 } else { 0.78 })
    } else {
        theme.rule.alpha(if theme.dark { 0.75 } else { 0.85 })
    };
    let mut wrap = col()
        .key(format!("{key_prefix}agent-hunk-card-{first_id}"))
        .motion(rune::Spring::NONE)
        .w_full()
        .min_w(0.0)
        .pl(12.0)
        .pt(6.0)
        .pb(4.0)
        .gap(6.0)
        .border_sides([0.0, 0.0, 0.0, 2.0], rail_color)
        .child(
            row()
                .w_full()
                .pb(4.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.32))
                .child(header),
        );

    match mode {
        crate::agent_inline_review::InlineDiffViewMode::Inline => {
            if let Some(deleted_strip) = build_open_deleted_strip(
                ctx,
                first_id,
                &before_md,
                &after_md,
                &ops,
                source_mode,
                theme,
            ) {
                wrap = wrap.child(deleted_strip);
            }
            wrap.child(block_el)
        }
        crate::agent_inline_review::InlineDiffViewMode::Split => {
            if ctx.avail_width >= 520.0 {
                wrap.child(build_open_split_comparison(
                    ctx,
                    first_id,
                    &before_md,
                    &after_md,
                    &ops,
                    source_mode,
                    block_el,
                    theme,
                ))
            } else {
                if let Some(deleted_strip) = build_open_deleted_strip(
                    ctx,
                    first_id,
                    &before_md,
                    &after_md,
                    &ops,
                    source_mode,
                    theme,
                ) {
                    wrap = wrap.child(deleted_strip);
                }
                wrap.child(block_el)
            }
        }
        crate::agent_inline_review::InlineDiffViewMode::Clean => wrap.child(block_el),
    }
}

pub(in crate::view) fn make_media_callbacks(
    ctx: &BlockRenderCtx<'_>,
) -> MediaCallbacks<WorkbenchState> {
    let doc_id = ctx.id;
    let pane_id = ctx.pane_id;
    let doc_rev = ctx.document.revision();
    let retry_path = ctx.doc_path.cloned();
    let editable = !ctx.policy.is_read_only();
    let wk_resize = ctx.wk.clone();
    MediaCallbacks::<WorkbenchState> {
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
                let decode_box = s
                    .windows
                    .values()
                    .next()
                    .map(|w| {
                        w.settings_panel
                            .applied_settings()
                            .typography
                            .max_line_width
                    })
                    .map_or(
                        crate::rich_islands::decode_box_for_column(
                            pica_settings::MAX_LINE_WIDTH_DEFAULT,
                        ),
                        crate::rich_islands::decode_box_for_column,
                    );
                s.app.islands.media.retry(
                    &doc,
                    &dest,
                    doc_rev,
                    &s.workspace.media_files(path),
                    decode_box,
                );
            }
        }),
        on_key: Rc::new(|s, doc, dest, ev, tx| {
            let Some(player) = s.app.islands.media.player(&doc, &dest) else {
                return false;
            };
            match handle_media_key(&player, ev) {
                crate::rich_islands::media::MediaKeyOutcome::Handled => true,
                crate::rich_islands::media::MediaKeyOutcome::Dismissed => {
                    let k = WorkbenchState::event_key(tx).to_owned();
                    if let Some(w) = s.windows.get_mut(&k) {
                        w.media_player_focus_index = None;
                    }
                    tx.focus(s.active_editor_key(&k), false);
                    true
                }
                crate::rich_islands::media::MediaKeyOutcome::Ignored => false,
            }
        }),
        on_resize_image: editable.then(|| {
            let cb: crate::rich_islands::media::MediaResizeCb<WorkbenchState> = Rc::new(
                move |s: &mut WorkbenchState,
                      node_range: Range<BufferOffset>,
                      spec: Option<crate::rich_islands::ImageSizeSpec>,
                      live_px: Option<f32>,
                      _tx: &mut rune::Tx| {
                    if let Some(px) = live_px {
                        s.with_window_mut(&wk_resize, |w| {
                            w.image_resize_preview = (px > 0.0).then_some((doc_id, node_range, px));
                        });
                        return;
                    }
                    s.with_window_mut(&wk_resize, |w| w.image_resize_preview = None);
                    let _ =
                        commit_image_width_resize(s, &wk_resize, doc_id, pane_id, node_range, spec);
                },
            );
            cb
        }),
        on_select_image: editable.then(|| {
            let cb: crate::rich_islands::media::MediaSelectImageCb<WorkbenchState> = Rc::new(
                ctx.wk
                    .on_action_tx(move |s, k, range: Range<BufferOffset>, tx| {
                        s.route(k, |w| {
                            if w.active_document() == Some(doc_id)
                                && w.window.active_pane_id(doc_id) == Some(pane_id)
                                && w.workspace
                                    .document(doc_id)
                                    .is_some_and(|doc| doc.revision() == doc_rev)
                            {
                                w.select_buffer_range(range, false);
                            }
                        });
                        tx.focus(s.active_editor_key(k), false);
                    }),
            );
            cb
        }),
        on_open_original: ctx.doc_path.cloned().map(|open_doc_path| {
            let wk_open = ctx.wk.clone();
            Rc::new(
                move |s: &mut WorkbenchState, _doc: String, dest: String, tx: &mut rune::Tx| {
                    let Some(rel) = crate::rich_islands::local_destination(&dest) else {
                        return;
                    };
                    let Some(abs) = s
                        .workspace
                        .media_files(&open_doc_path)
                        .resolve_local_preview(rel)
                    else {
                        return;
                    };
                    if let Ok(ws_rel) = abs.strip_prefix(s.workspace.root()) {
                        let rel_str = ws_rel.to_string_lossy().replace('\\', "/");
                        let _ = crate::workbench_host::open_workspace_path(
                            s,
                            wk_open.as_str(),
                            &rel_str,
                            false,
                            tx,
                        );
                    }
                },
            ) as _
        }),
    }
}

/// Commits a Live image width resize or preset rewrite for `node_range` on `doc_id`
/// (verifying that `pane_id` is still editable) and routes unified post-commit
/// mutation notifications when the buffer actually changed.
pub(crate) fn commit_image_width_resize(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    pane_id: pica_editor::PaneId,
    node_range: Range<BufferOffset>,
    spec: Option<crate::rich_islands::ImageSizeSpec>,
) -> bool {
    let committed = if let Some(doc) = state.workspace.document_mut(doc_id) {
        let pane_editable = doc
            .pane(pane_id)
            .is_some_and(|pane| !pane.projection().is_read_only());
        if !pane_editable {
            false
        } else {
            let end_bound = doc.text().end();
            if node_range.start <= node_range.end && node_range.end <= end_bound {
                let raw = doc.text().slice(node_range.clone()).to_string();
                if let Some(rewritten) = rewrite_image_source_width(&raw, spec)
                    && rewritten != raw
                {
                    let rev = doc.revision();
                    let edit_tx =
                        pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                            node_range, rewritten,
                        )])
                        .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
                    if doc
                        .commit(
                            Some(pane_id),
                            &edit_tx,
                            Some(rev),
                            crate::state::monotonic_now_timestamp(),
                        )
                        .is_ok()
                    {
                        doc.break_undo_step();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        }
    } else {
        false
    };
    if committed {
        state.notify_document_mutated(window_key, doc_id);
    }
    committed
}
