use std::rc::Rc;

use pica_lark::PullKind;
use pica_lark::docx::{Keep, NewDocument, RichLoss, Upload};
use pica_workspace::WorkspacePath;
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{ButtonVariant, Checkbox, Dialog, SegmentedControl};

use crate::i18n;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{mount_dialog, sunken_card};

use super::dialogs::ModalCx;
use super::helpers::{is_zh_locale, loss_text, skipped_media_text, target_name};
use super::state::{FeishuHostState, PendingModalAction};
use super::types::{ConflictResolver, CreateDestination, ReviewKind};
use super::{CONFLICT_PREVIEW_LINES, MODAL_KEY};

pub(super) fn build_create_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    feishu: &FeishuHostState,
    request: &NewDocument,
    destination: CreateDestination,
    upload: Option<&Upload>,
    error: Option<&str>,
    layer: &mut Vec<El>,
) {
    let mut body = col().w_full().gap(10.0);
    let footer = if let Some(upload) = upload {
        let title = i18n::tr_fmt!("feishu_sync.create_summary", title => upload.title.clone());
        let target =
            i18n::tr_fmt!("feishu_sync.create_target", target => target_name(&request.parent));
        body = body
            .child(
                text(title)
                    .font(mcx.theme.ui)
                    .color(mcx.theme.ink)
                    .wrap_anywhere(),
            )
            .child(
                text(target)
                    .key("feishu-create-target")
                    .font(mcx.theme.detail)
                    .color(mcx.theme.muted)
                    .wrap_anywhere(),
            )
            .child(upload_summary_el(upload, mcx.theme));
        let back = {
            let get_mut = Rc::clone(&mcx.get_mut);
            move |s: &mut S| get_mut(s).back_to_create_destination()
        };
        row()
            .gap(8.0)
            .child(mcx.btn(
                "feishu-create-back",
                if is_zh_locale() {
                    "返回".to_owned()
                } else {
                    "Back".to_owned()
                },
                ButtonVariant::Ghost,
                false,
                back,
            ))
            .child(mcx.cancel_btn("feishu-create-cancel"))
            .child(mcx.btn_tx(
                "feishu-create-confirm",
                i18n::tr("feishu_sync.create_confirm"),
                ButtonVariant::Submit,
                false,
                mcx.action(PendingModalAction::ConfirmCreate),
            ))
    } else {
        let labels = [
            i18n::tr("feishu_sync.parent_root"),
            i18n::tr("feishu_sync.parent_library"),
            i18n::tr("feishu_sync.parent_token"),
        ];
        let seg = SegmentedControl::new(&labels, Some(destination.index()))
            .fit()
            .on_pick({
                let get_mut = Rc::clone(&mcx.get_mut);
                move |s: &mut S, idx: usize, _tx: &mut Tx| {
                    get_mut(s).set_create_destination(CreateDestination::from_index(idx));
                }
            })
            .build(&mcx.kit)
            .key("feishu-create-location");
        body = body
            .child(
                text(i18n::tr("feishu_sync.create_location"))
                    .font(mcx.theme.detail)
                    .color(mcx.theme.muted),
            )
            .child(seg);
        if destination == CreateDestination::FolderOrWiki {
            let get_mut = Rc::clone(&mcx.get_mut);
            body = body.child(mcx.input(
                feishu.parent_edit(),
                "feishu-parent-input",
                i18n::tr("feishu_sync.parent_placeholder"),
                move |s: &mut S| get_mut(s).parent_edit_mut(),
                PendingModalAction::CreatePreview,
            ));
        }
        row()
            .gap(8.0)
            .child(mcx.cancel_btn("feishu-create-cancel"))
            .child(mcx.btn_tx(
                "feishu-create-next",
                i18n::tr("feishu_sync.create_next"),
                ButtonVariant::Submit,
                false,
                mcx.action(PendingModalAction::CreatePreview),
            ))
    };
    if let Some(msg) = error {
        body = body.child(
            text(msg)
                .key("feishu-create-error")
                .font(mcx.theme.detail)
                .color(mcx.theme.error)
                .wrap_anywhere(),
        );
    }
    Dialog::new(MODAL_KEY, i18n::tr("feishu_sync.create_title"))
        .open(true)
        .fit()
        .width(560.0)
        .body_padded(true)
        .body_scrollable(true)
        .close_button(false)
        .on_close(mcx.close())
        .child(body)
        .footer(footer)
        .build(&mcx.kit, layer);
}

pub(super) fn build_diff_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    feishu: &FeishuHostState,
    path: &WorkspacePath,
    remote_title: &str,
    counts: (usize, usize),
    layer: &mut Vec<El>,
) {
    let subtitle = if remote_title.is_empty() {
        path.to_string()
    } else {
        format!("{path} — {remote_title}")
    };
    let body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .child(
            text(i18n::tr("feishu_sync.diff_legend"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        )
        .child(mcx.diff_toolbar(feishu.diff_state().mode(), Some(counts)))
        .child(mcx.diff_frame(feishu));
    mount_dialog(
        MODAL_KEY,
        &i18n::tr("feishu_sync.diff_title"),
        Some(&subtitle),
        860.0,
        Some(580.0),
        body,
        mcx.btn(
            "feishu-diff-close",
            i18n::tr("feishu_sync.close"),
            ButtonVariant::Neutral,
            false,
            mcx.close(),
        ),
        mcx.close(),
        &mcx.kit,
        layer,
    );
}

pub(super) fn build_review_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    feishu: &FeishuHostState,
    kind: &ReviewKind,
    layer: &mut Vec<El>,
) {
    let (title_key, summary_key, confirm_key, variant, enabled, has_diff) = match kind {
        ReviewKind::Pull { pull, has_diff, .. } => {
            let sum = match pull.kind {
                PullKind::Pull => "feishu_sync.pull_summary",
                PullKind::Merge => "feishu_sync.merge_summary",
                PullKind::Converged => "feishu_sync.rebase_summary",
            };
            (
                "feishu_sync.review_title",
                sum,
                "feishu_sync.apply",
                ButtonVariant::Submit,
                true,
                *has_diff,
            )
        }
        ReviewKind::Rendering { has_diff, .. } => (
            "feishu_sync.review_title",
            "feishu_sync.rendering_summary",
            "feishu_sync.apply",
            ButtonVariant::Submit,
            true,
            *has_diff,
        ),
        ReviewKind::Push {
            push,
            acknowledged,
            has_diff,
            ..
        } => (
            "feishu_sync.review_title",
            "feishu_sync.push_summary",
            "feishu_sync.push_confirm",
            ButtonVariant::Submit,
            push.losses.is_empty() || *acknowledged,
            *has_diff,
        ),
        ReviewKind::Unlink { .. } => (
            "feishu_sync.unlink_title",
            "feishu_sync.unlink_summary",
            "feishu_sync.unlink",
            ButtonVariant::Danger,
            true,
            false,
        ),
    };
    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(10.0).child(
        text(i18n::tr(summary_key))
            .font(mcx.theme.ui)
            .color(mcx.theme.ink)
            .wrap_anywhere(),
    );
    match kind {
        ReviewKind::Pull { pull, .. } | ReviewKind::Rendering { pull, .. } => {
            if !pull.media.skipped.is_empty() {
                body = body.child(
                    text(skipped_media_text(pull.media.skipped.len()))
                        .font(mcx.theme.detail)
                        .color(mcx.theme.warning)
                        .wrap_anywhere(),
                );
            }
        }
        ReviewKind::Push {
            push, acknowledged, ..
        } => {
            let mut details = col().w_full().gap(8.0);
            if !push.losses.is_empty() {
                details = details.child(loss_warnings_el(&push.losses, mcx.theme));
            }
            if !push.upload.staged.is_empty() || !push.upload.refused.is_empty() {
                details = details.child(upload_summary_el(&push.upload, mcx.theme));
            }
            if has_diff {
                details = rune_kit::ScrollBar::scroll_bar(
                    details.max_h(160.0).scroll(ScrollSpec::default()),
                    &mcx.kit,
                );
            }
            body = body.child(details);
            if !push.losses.is_empty() {
                let get_mut = Rc::clone(&mcx.get_mut);
                body = body.child(
                    Checkbox::new(*acknowledged)
                        .label(i18n::tr("feishu_sync.acknowledge"))
                        .on_toggle(move |s: &mut S| get_mut(s).toggle_push_acknowledged())
                        .build(&mcx.kit)
                        .key("feishu-acknowledge"),
                );
            }
        }
        ReviewKind::Unlink { record, path } => {
            body = body.child(
                sunken_card(mcx.theme)
                    .child(
                        text(path.to_string())
                            .font(mcx.theme.detail)
                            .color(mcx.theme.ink),
                    )
                    .child(
                        text(record.file_name.clone())
                            .font(mcx.theme.detail)
                            .color(mcx.theme.muted),
                    ),
            );
        }
    }
    if has_diff {
        body = body
            .child(mcx.diff_toolbar(feishu.diff_state().mode(), None))
            .child(mcx.diff_frame(feishu));
    }
    let footer = row()
        .gap(8.0)
        .child(mcx.cancel_btn("feishu-review-cancel"))
        .child(mcx.btn_tx(
            "feishu-review-confirm",
            i18n::tr(confirm_key),
            variant,
            !enabled,
            mcx.action(PendingModalAction::ConfirmReview),
        ));
    let dialog = Dialog::new(MODAL_KEY, i18n::tr(title_key))
        .open(true)
        .body_padded(true)
        .close_button(false)
        .on_close(mcx.close())
        .child(body)
        .footer(footer);
    let dialog = if has_diff {
        dialog.width(820.0).height(580.0)
    } else {
        dialog.width(540.0).fit().body_scrollable(true)
    };
    dialog.build(&mcx.kit, layer);
}

pub(super) fn build_conflict_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    resolver: &ConflictResolver,
    layer: &mut Vec<El>,
) {
    let summary = i18n::tr_fmt!("feishu_sync.conflict_summary", count => resolver.blocks().len());
    let (local_label, remote_label) = (
        i18n::tr("feishu_sync.block_local"),
        i18n::tr("feishu_sync.block_remote"),
    );
    let mut blocks_col = col().w_full().gap(12.0);
    for (index, block) in resolver.blocks().iter().enumerate() {
        let choice = resolver.choice(index).unwrap_or(Keep::Local);
        let title = i18n::tr_fmt!("feishu_sync.conflict_block", number => (index + 1).to_string());
        let picker = SegmentedControl::new(
            &[&local_label, &remote_label],
            Some(usize::from(choice == Keep::Remote)),
        )
        .fit()
        .on_pick({
            let get_mut = Rc::clone(&mcx.get_mut);
            move |s: &mut S, pick: usize, _tx: &mut Tx| {
                get_mut(s)
                    .set_conflict_choice(index, if pick == 1 { Keep::Remote } else { Keep::Local });
            }
        })
        .build(&mcx.kit)
        .key(format!("feishu-conflict-pick-{index}"));
        let block_card = col()
            .key(format!("feishu-conflict-block-{index}"))
            .w_full()
            .min_w(0.0)
            .pb(12.0)
            .gap(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], mcx.theme.rule.alpha(0.6))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .child(text(title).font(mcx.theme.ui).color(mcx.theme.ink))
                    .child(spacer())
                    .child(picker),
            )
            .child(conflict_side_box(
                &local_label,
                &block.local,
                choice == Keep::Local,
                mcx.theme,
            ))
            .child(conflict_side_box(
                &remote_label,
                &block.remote,
                choice == Keep::Remote,
                mcx.theme,
            ));
        blocks_col = blocks_col.child(block_card);
    }
    let body = col()
        .w_full()
        .gap(12.0)
        .child(
            text(summary)
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        )
        .child(blocks_col);
    let footer = row()
        .gap(8.0)
        .flex_wrap()
        .child(mcx.cancel_btn("feishu-conflict-cancel"))
        .child(mcx.btn_tx(
            "feishu-keep-local",
            i18n::tr("feishu_sync.keep_local"),
            ButtonVariant::Outline,
            false,
            mcx.action(PendingModalAction::ApplyConflict(Some(Keep::Local))),
        ))
        .child(mcx.btn_tx(
            "feishu-keep-remote",
            i18n::tr("feishu_sync.keep_remote"),
            ButtonVariant::Outline,
            false,
            mcx.action(PendingModalAction::ApplyConflict(Some(Keep::Remote))),
        ))
        .child(mcx.btn_tx(
            "feishu-conflict-apply",
            i18n::tr("feishu_sync.conflict_apply"),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::ApplyConflict(None)),
        ));
    Dialog::new(MODAL_KEY, i18n::tr("feishu_sync.review_title"))
        .open(true)
        .width(720.0)
        .height(560.0)
        .body_padded(true)
        .body_scrollable(true)
        .close_button(false)
        .on_close(mcx.close())
        .child(body)
        .footer(footer)
        .build(&mcx.kit, layer);
}

fn conflict_side_box(label: &str, content: &str, selected: bool, theme: WorkbenchTheme) -> El {
    let mut lines: Vec<&str> = content.lines().take(CONFLICT_PREVIEW_LINES).collect();
    if content.lines().nth(CONFLICT_PREVIEW_LINES).is_some() {
        lines.push("…");
    }
    let preview = if lines.is_empty() {
        "(empty)".to_owned()
    } else {
        lines.join("\n")
    };
    let mut box_el = col().w_full().px(10.0).py(7.0).gap(2.0).fill(theme.sunken);
    if selected {
        box_el = box_el.border_sides([0.0, 0.0, 0.0, 2.0], theme.accent);
    }
    box_el
        .child(text(label).font(theme.detail).color(theme.muted))
        .child(
            text(preview)
                .font(theme.source)
                .color(theme.ink)
                .wrap_anywhere(),
        )
}

pub(super) fn loss_warnings_el(losses: &[RichLoss], theme: WorkbenchTheme) -> El {
    let (warn_ink, warn_bg) = theme.callout_colors(crate::theme::CalloutFamily::Warning);
    let mut list = col()
        .key("feishu-losses")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .fill(warn_bg)
        .border_sides([0.0, 0.0, 0.0, 2.0], warn_ink.alpha(0.65))
        .child(
            text(i18n::tr("feishu_sync.losses_heading"))
                .font(theme.detail)
                .color(warn_ink)
                .wrap_anywhere(),
        );
    for loss in losses {
        list = list.child(
            text(format!("· {}", loss_text(loss)))
                .font(theme.detail)
                .color(warn_ink)
                .wrap_anywhere(),
        );
    }
    list
}

fn upload_summary_el(upload: &Upload, theme: WorkbenchTheme) -> El {
    let mut list = col().w_full().gap(4.0);
    if !upload.staged.is_empty() {
        let heading = i18n::tr_fmt!("feishu_sync.uploads", count => upload.staged.len());
        list = list.child(
            text(heading)
                .font(theme.detail)
                .color(theme.ink)
                .wrap_anywhere(),
        );
        for media in &upload.staged {
            list = list.child(
                text(format!("· {}", media.name))
                    .font(theme.detail)
                    .color(theme.muted),
            );
        }
    }
    if !upload.refused.is_empty() {
        let heading = i18n::tr_fmt!("feishu_sync.refused", count => upload.refused.len());
        list = list.child(
            text(heading)
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
        for name in &upload.refused {
            list = list.child(
                text(format!("· {name}"))
                    .font(theme.detail)
                    .color(theme.warning)
                    .wrap_anywhere(),
            );
        }
    }
    list
}
