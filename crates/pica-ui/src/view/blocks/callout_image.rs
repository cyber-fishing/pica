//! Standalone image object action wrapper and foldable callout title header.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{BlockControl, DisplayChange, containers::*, table_code::*};

pub(super) fn wrap_image_object_card(
    ctx: &BlockRenderCtx<'_>,
    blk_idx: usize,
    embed: &crate::rich_islands::MediaEmbed,
    box_key: String,
    key_stem: String,
    caret_here: bool,
    card: El,
) -> El {
    let selected = ctx.selection_buffer == embed.node_range || caret_here;
    let edit_active = ctx
        .state
        .window
        .sub
        .rich_editor
        .active_range_for(ctx.id)
        .is_some_and(|r| r.start < embed.node_range.end && r.end > embed.node_range.start);
    let node_start = embed.node_range.start;
    let can_edit = !ctx.policy.is_read_only();
    let raw_md = ctx
        .document
        .text()
        .slice(embed.node_range.clone())
        .into_owned();
    let doc_id = ctx.id;
    let dest_copy_img = embed.destination.clone();
    let dest_export = embed.destination.clone();
    let doc_path_export = ctx.doc_path.cloned();
    let wk_edit = ctx.wk.clone();
    let wk_copy_img = ctx.wk.clone();
    let wk_copy = ctx.wk.clone();
    let wk_export = ctx.wk.clone();
    let action_bar = super::object_toolbar::rich_object_icon_bar_with_copy_image(
        super::object_toolbar::RichObjectBarSpec {
            key_stem,
            edit_active,
            visible_at_rest: selected || edit_active,
            copied: false,
            edit_tip: crate::i18n::tr("editor.edit_object"),
            copy_tip: crate::i18n::tr("editor.copy_image_link"),
            export_tip: crate::i18n::tr("editor.export_image"),
            on_edit: can_edit.then(|| {
                wk_edit.on_tx(move |s, k, tx| {
                    let _ = crate::rich_editor::open_rich_editor_at(s, k, blk_idx, node_start, tx);
                })
            }),
            on_copy: Some(wk_copy.on_tx(move |s, k, tx| {
                tx.copy(raw_md.clone());
                if let Some(w) = s.windows.get_mut(k) {
                    w.sub.toasts.push_success(
                        crate::i18n::tr("editor.copied_code"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            })),
            on_export: doc_path_export.map(|open_doc_path| {
                wk_export.on_tx(move |s, k, tx| {
                    if let Some(rel) = crate::rich_islands::local_destination(&dest_export)
                        && let Some(abs) = s
                            .workspace
                            .media_files(&open_doc_path)
                            .resolve_local_preview(rel)
                    {
                        let name = abs
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("image.png")
                            .to_owned();
                        crate::native_export::export_local_file_copy(
                            s,
                            abs,
                            name,
                            k.to_owned(),
                            tx,
                        );
                    } else {
                        s.toast_warning(k, crate::i18n::tr("editor.export_image"), tx);
                    }
                })
            }),
        },
        Some((
            crate::i18n::tr("editor.copy_image"),
            wk_copy_img.on_tx(move |s, k, tx| {
                let _ =
                    crate::rich_editor::copy_image_to_clipboard(s, k, doc_id, &dest_copy_img, tx);
            }),
        )),
        ctx.theme,
    );
    let mut box_el = col()
        .key(box_key)
        .hover_group()
        .hover_delays(
            std::time::Duration::ZERO,
            std::time::Duration::from_millis(140),
        )
        .w_full()
        .radius(8.0)
        .gap(2.0)
        .fill(if selected {
            ctx.theme.accent.alpha(0.08)
        } else {
            Color::TRANSPARENT
        });
    if selected || edit_active {
        box_el = box_el.border(1.0, ctx.theme.accent.alpha(0.55));
    }
    box_el
        .child(
            row()
                .w_full()
                .px(4.0)
                .pt(2.0)
                .items_center()
                .child(rune::spacer())
                .child(action_bar),
        )
        .child(card)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_callout_title_row(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
    kind: &str,
    callout_fold: Option<bool>,
    callout_fold_key: Option<&str>,
    callout_is_collapsed: bool,
    empty_callout_title: bool,
    rendered_leaf: El,
) -> El {
    let theme = ctx.theme;
    let family = CalloutFamily::from_kind(kind);
    let (accent, _) = theme.callout_colors(family);
    let stable_id = ctx.block_stable_id(block.index);
    let title_content = if empty_callout_title {
        let blk_idx = block.index;
        let rel_off = leaf
            .content_range
            .start
            .get()
            .saturating_sub(block.range.start.get());
        text(callout_default_title(kind))
            .key(format!(
                "{}{}",
                ctx.key_prefix,
                crate::document::stable_leaf_key(stable_id, leaf.index)
            ))
            .font(TextStyle::new(theme.label_sm.size, 620.0).lh(theme.label_sm.line_height))
            .color(accent)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                focus_block_offset(s, tx, blk_idx, rel_off);
            })
    } else {
        rendered_leaf
    };
    let toggle_on_title =
        callout_fold.is_some() && (callout_is_collapsed || ctx.policy.is_read_only());
    let title_slot = if toggle_on_title {
        let control = BlockControl {
            id: ctx.id,
            revision: ctx.document.revision(),
            fold_key: callout_fold_key.map(str::to_owned),
        };
        let blk_idx_fold = block.index;
        let next_collapsed = !callout_is_collapsed;
        el().grow(1.0)
            .min_w(0.0)
            .cursor(Cursor::Pointer)
            .on_press(ctx.wk.on_tx(move |s, k, tx| {
                control.apply(
                    s,
                    k,
                    blk_idx_fold,
                    DisplayChange::Callout(next_collapsed),
                    tx,
                );
            }))
            .child(title_content)
    } else {
        el().grow(1.0).min_w(0.0).child(title_content)
    };
    let mut title_row = row().w_full().gap(8.0).items_center().child(title_slot);
    if callout_fold.is_some() {
        let control = BlockControl {
            id: ctx.id,
            revision: ctx.document.revision(),
            fold_key: callout_fold_key.map(str::to_owned),
        };
        let blk_idx_fold = block.index;
        let next_collapsed = !callout_is_collapsed;
        let chevron = if callout_is_collapsed { "▸" } else { "▾" };
        let toggle_btn = crate::ui_kit::button_base(
            format!("{}callout-fold-b{blk_idx_fold}", ctx.key_prefix),
            if callout_is_collapsed {
                "Expand callout"
            } else {
                "Collapse callout"
            },
            theme,
        )
        .size(22.0, 22.0)
        .center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .on_press(ctx.wk.on_tx(move |s, k, tx| {
            control.apply(
                s,
                k,
                blk_idx_fold,
                DisplayChange::Callout(next_collapsed),
                tx,
            );
        }))
        .child(
            text(chevron)
                .font(theme.label_sm)
                .color(accent)
                .a11y_hidden(),
        );
        title_row = title_row.child(toggle_btn);
    }
    title_row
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
