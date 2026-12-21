//! Inline Agent review diffs, hunk anchoring, and media resize/interaction callbacks.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    containers::*, leaf_islands::*, leaf_render::*, math_wrappers::*, semantic::*, table_code::*,
};

/// Resolves the single canonical top-level block index that owns an inline
/// Agent review hunk or merge conflict, skipping leading `BlankLines`.
pub(in crate::view) fn range_anchor_block(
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

pub(in crate::view) fn clamp_diff_preview(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (line_idx, line) in raw.trim().lines().enumerate() {
        if line_idx >= 4 || out.chars().count() >= max_chars {
            truncated = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        for ch in line.chars() {
            if out.chars().count() >= max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
        }
    }
    if truncated {
        out.push('…');
    }
    out
}

pub(super) fn collect_clamped_hunk_ops(
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    max_chars: usize,
) -> Vec<crate::agent_inline_review::DiffOp> {
    let mut before_all = String::new();
    let mut after_all = String::new();
    for h in hunks {
        if !before_all.is_empty() && !h.before_text.is_empty() {
            before_all.push(' ');
        }
        before_all.push_str(h.before_text.trim());
        if !after_all.is_empty() && !h.after_text.is_empty() {
            after_all.push(' ');
        }
        after_all.push_str(h.after_text.trim());
    }
    let before_clamped = clamp_diff_preview(&before_all, max_chars);
    let after_clamped = clamp_diff_preview(&after_all, max_chars);
    crate::agent_inline_review::diff_editorial_tokens(&before_clamped, &after_clamped)
}

pub(in crate::view) fn build_editorial_unified_diff(
    key_prefix: &str,
    first_id: u64,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    theme: WorkbenchTheme,
) -> Option<El> {
    let ops = collect_clamped_hunk_ops(hunks, 260);
    if ops.is_empty() {
        return None;
    }
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    Some(
        col()
            .key(format!("{key_prefix}agent-hunk-diff-{first_id}"))
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(theme.canvas.alpha(if theme.dark { 0.72 } else { 0.88 }))
            .border(1.0, theme.rule.alpha(0.45))
            .clip_rounded(6.0)
            .child(crate::diff_ui::editorial_inline_diff_el(&ops, style)),
    )
}

pub(in crate::view) fn build_editorial_split_diff(
    key_prefix: &str,
    first_id: u64,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    theme: WorkbenchTheme,
) -> Option<El> {
    let ops = collect_clamped_hunk_ops(hunks, 240);
    if ops.is_empty() {
        return None;
    }
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    Some(
        row()
            .key(format!("{key_prefix}agent-hunk-split-{first_id}"))
            .w_full()
            .min_w(0.0)
            .radius(6.0)
            .fill(theme.canvas.alpha(if theme.dark { 0.78 } else { 0.92 }))
            .border(1.0, theme.rule.alpha(0.48))
            .clip_rounded(6.0)
            .items_start()
            .child(crate::diff_ui::editorial_split_diff_el(
                &ops,
                crate::i18n::tr("review.inline_before_label"),
                crate::i18n::tr("review.inline_after_label"),
                style,
                theme,
            )),
    )
}

pub(in crate::view) fn wrap_block_with_inline_review(
    key_prefix: &str,
    block_el: El,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    is_active: bool,
    is_read_only: bool,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    theme: WorkbenchTheme,
) -> El {
    let first_id = hunks[0].id;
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

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(el().size(5.0, 5.0).radius(2.5).fill(if is_active {
                    theme.accent
                } else {
                    theme.muted.alpha(0.45)
                }))
                .child(text(badge_text).font(theme.caption).color(theme.muted)),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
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
                    .h(20.0),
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
                    .h(20.0),
                ),
        );

    if matches!(mode, crate::agent_inline_review::InlineDiffViewMode::Clean) {
        return col()
            .key(format!("{key_prefix}agent-hunk-card-{first_id}"))
            .w_full()
            .gap(6.0)
            .py(4.0)
            .child(
                row()
                    .w_full()
                    .pb(4.0)
                    .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.35))
                    .child(header),
            )
            .child(block_el);
    }

    let mut card = col()
        .key(format!("{key_prefix}agent-hunk-card-{first_id}"))
        .w_full()
        .gap(8.0)
        .px(10.0)
        .py(8.0)
        .fill(theme.sunken.alpha(if theme.dark { 0.42 } else { 0.52 }))
        .border_sides(
            [1.0, 0.0, 1.0, 0.0],
            if is_active {
                theme.accent.alpha(if theme.dark { 0.45 } else { 0.35 })
            } else {
                theme.rule.alpha(0.55)
            },
        )
        .child(header);

    match mode {
        crate::agent_inline_review::InlineDiffViewMode::Inline => {
            if let Some(diff_el) = build_editorial_unified_diff(key_prefix, first_id, hunks, theme)
            {
                card = card.child(diff_el);
            }
        }
        crate::agent_inline_review::InlineDiffViewMode::Split => {
            if let Some(split_el) = build_editorial_split_diff(key_prefix, first_id, hunks, theme) {
                card = card.child(split_el);
            }
        }
        crate::agent_inline_review::InlineDiffViewMode::Clean => {}
    }

    card.child(block_el)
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
                                if object_inspector_visible(w.window) {
                                    w.select_buffer_range(range, false);
                                } else {
                                    let inside = BufferOffset::new(range.start.get() + 1);
                                    w.select_buffer_range(inside..inside, false);
                                }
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
