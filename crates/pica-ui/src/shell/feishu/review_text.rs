//! The words of the Feishu confirmations: what is at risk, which files are
//! uploaded and which are not.

use gpui::{Div, InteractiveElement as _, ParentElement as _, SharedString, Styled as _, div, px};
use pica_lark::docx::{RichKind, RichLoss, Upload};

use crate::i18n;
use crate::theme::ShellTheme;

/// One line of dialog text.
pub(super) fn line(shell: ShellTheme, text: SharedString) -> Div {
    div().text_size(px(shell.ui_font_size)).child(text)
}

/// A vertical stack.
pub(super) fn column(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap)).min_w_0()
}

/// The at-risk list of an overwrite.
pub(super) fn loss_lines(shell: ShellTheme, losses: &[RichLoss]) -> Vec<Div> {
    let mut lines = Vec::new();
    if !losses.is_empty() {
        lines.push(line(shell, i18n::tr("feishu_sync.losses_heading")));
    }
    for loss in losses {
        lines.push(
            line(shell, loss_text(loss))
                .debug_selector(|| "feishu-loss".to_owned())
                .text_color(shell.warning),
        );
    }
    lines
}

/// Each file that is uploaded, and each local reference that is not.
pub(super) fn upload_lines(shell: ShellTheme, upload: &Upload) -> Vec<Div> {
    let mut lines = Vec::new();
    if !upload.staged.is_empty() {
        lines.push(line(
            shell,
            count_text("feishu_sync.uploads", upload.staged.len()),
        ));
        lines.extend(upload.staged.iter().map(|media| {
            line(shell, format!("· {}", media.name).into())
                .debug_selector(|| "feishu-upload".to_owned())
        }));
    }
    if !upload.refused.is_empty() {
        lines.push(
            line(
                shell,
                count_text("feishu_sync.refused", upload.refused.len()),
            )
            .text_color(shell.warning),
        );
        lines.extend(upload.refused.iter().map(|name| {
            line(shell, format!("· {name}").into()).debug_selector(|| "feishu-refused".to_owned())
        }));
    }
    lines
}

fn count_text(key: &str, count: usize) -> SharedString {
    i18n::text(key, &[("count".to_owned(), count.to_string())], key)
}

fn loss_text(loss: &RichLoss) -> SharedString {
    let key = match loss.kind {
        RichKind::Image => "feishu_sync.loss_image",
        RichKind::Attachment => "feishu_sync.loss_attachment",
        RichKind::TableMedia => "feishu_sync.loss_table_media",
        RichKind::Whiteboard => "feishu_sync.loss_whiteboard",
        RichKind::Sheet => "feishu_sync.loss_sheet",
        RichKind::Bitable => "feishu_sync.loss_bitable",
        RichKind::SyncedBlock => "feishu_sync.loss_synced",
        RichKind::ChatCard => "feishu_sync.loss_chat_card",
        RichKind::Task => "feishu_sync.loss_task",
        RichKind::Layout => "feishu_sync.loss_layout",
        RichKind::Embed => "feishu_sync.loss_embed",
        RichKind::Mindnote => "feishu_sync.loss_mindnote",
        RichKind::Mention => "feishu_sync.loss_mention",
        RichKind::Reference => "feishu_sync.loss_reference",
        RichKind::Comments => "feishu_sync.loss_comments",
        RichKind::RemoteReference => "feishu_sync.loss_remote_reference",
        RichKind::Other => "feishu_sync.loss_other",
    };
    i18n::text(
        key,
        &[
            ("count".to_owned(), loss.count.to_string()),
            ("names".to_owned(), loss.names.join(", ")),
        ],
        key,
    )
}
