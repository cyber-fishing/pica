//! The confirmation dialog of a Feishu sync: what would change, what is at
//! risk, and the one choice the user makes. Nothing here writes anything; the
//! buttons hand the decision back to the workbench.

use std::sync::Arc;

use gpui::{
    Context, Div, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, WeakEntity, Window, div, px,
};
use pica_lark::PullKind;
use pica_lark::SyncRecord;
use pica_lark::docx::{DocxConflict, DocxPull, DocxPush, Keep, RichKind};
use pica_workspace::DocumentId;

use crate::components::{self, Button, Checkbox};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::theme::{ShellTheme, Theme};

/// What the dialog asks about.
#[derive(Clone)]
pub(super) enum Review {
    /// Apply the document's text (or a merge) to the note.
    Pull(Arc<DocxPull>),
    /// Both sides changed the same lines.
    Conflict(Arc<DocxConflict>),
    /// Overwrite the document with the note.
    Push(Arc<DocxPush>),
    /// Remove the link.
    Unlink(Arc<SyncRecord>),
}

pub(super) struct ReviewDialog {
    review: Review,
    document: Option<DocumentId>,
    host: WeakEntity<WorkbenchView>,
    acknowledged: bool,
}

impl ReviewDialog {
    pub(super) fn new(
        review: Review,
        document: Option<DocumentId>,
        host: WeakEntity<WorkbenchView>,
    ) -> Self {
        Self {
            review,
            document,
            host,
            acknowledged: false,
        }
    }

    pub(super) fn title(review: &Review) -> SharedString {
        i18n::tr(match review {
            Review::Unlink(_) => "feishu_sync.unlink_title",
            _ => "feishu_sync.review_title",
        })
    }

    fn decide(&self, window: &mut Window, cx: &mut Context<Self>, choice: Choice) {
        components::close_dialog(window, cx);
        let (review, document) = (self.review.clone(), self.document);
        let _ = self.host.update(cx, |view, cx| {
            view.decided_feishu(review, document, choice, window, cx);
        });
    }
}

/// The user's decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    /// Apply a pull/merge, overwrite the document, or unlink.
    Confirm,
    /// Resolve a conflict with one whole side.
    Keep(Keep),
}

impl Render for ReviewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut body = column(shell.space_md).child(line(shell, summary(&self.review)));
        if let Review::Push(push) = &self.review {
            body = body.children(push_details(shell, push));
            if !push.losses.is_empty() {
                let view = cx.entity();
                body = body.child(
                    Checkbox::new("feishu-acknowledge")
                        .checked(self.acknowledged)
                        .label(i18n::tr("feishu_sync.acknowledge"))
                        .on_change(move |checked, _, cx| {
                            view.update(cx, |this, cx| {
                                this.acknowledged = checked;
                                cx.notify();
                            });
                        }),
                );
            }
        }
        body.child(self.footer(cx))
    }
}

impl ReviewDialog {
    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let cancel = Button::new("feishu-review-cancel")
            .label(i18n::tr("feishu_sync.cancel"))
            .on_click(|_, window, cx| components::close_dialog(window, cx));
        let confirm = |id: &'static str,
                       label: &'static str,
                       choice: Choice,
                       enabled: bool,
                       cx: &mut Context<Self>| {
            Button::new(id)
                .label(i18n::tr(label))
                .primary()
                .disabled(!enabled)
                .on_click(cx.listener(move |this, _, window, cx| this.decide(window, cx, choice)))
        };
        let row = div()
            .flex()
            .justify_end()
            .gap(px(shell.space_sm))
            .child(cancel);
        match &self.review {
            Review::Pull(_) => row.child(confirm(
                "feishu-apply",
                "feishu_sync.apply",
                Choice::Confirm,
                true,
                cx,
            )),
            Review::Unlink(_) => row.child(confirm(
                "feishu-unlink-confirm",
                "feishu_sync.unlink",
                Choice::Confirm,
                true,
                cx,
            )),
            Review::Push(push) => {
                let enabled = push.losses.is_empty() || self.acknowledged;
                row.child(confirm(
                    "feishu-push-confirm",
                    "feishu_sync.push_confirm",
                    Choice::Confirm,
                    enabled,
                    cx,
                ))
            }
            Review::Conflict(_) => row
                .child(confirm(
                    "feishu-keep-local",
                    "feishu_sync.keep_local",
                    Choice::Keep(Keep::Local),
                    true,
                    cx,
                ))
                .child(confirm(
                    "feishu-keep-remote",
                    "feishu_sync.keep_remote",
                    Choice::Keep(Keep::Remote),
                    true,
                    cx,
                )),
        }
    }
}

fn summary(review: &Review) -> SharedString {
    match review {
        Review::Pull(pull) => i18n::tr(match pull.kind {
            PullKind::Pull => "feishu_sync.pull_summary",
            PullKind::Merge => "feishu_sync.merge_summary",
            PullKind::Converged => "feishu_sync.rebase_summary",
        }),
        Review::Conflict(conflict) => i18n::text(
            "feishu_sync.conflict_summary",
            &[("count".to_owned(), conflict.conflicts.len().to_string())],
            "Both sides changed the same lines.",
        ),
        Review::Push(_) => i18n::tr("feishu_sync.push_summary"),
        Review::Unlink(_) => i18n::tr("feishu_sync.unlink_summary"),
    }
}

fn push_details(shell: ShellTheme, push: &DocxPush) -> Vec<Div> {
    let mut lines = Vec::new();
    if !push.losses.is_empty() {
        lines.push(line(shell, i18n::tr("feishu_sync.losses_heading")));
    }
    for loss in &push.losses {
        lines.push(
            line(shell, loss_text(loss.kind, loss.count))
                .debug_selector(|| "feishu-loss".to_owned())
                .text_color(shell.warning),
        );
    }
    if !push.upload.staged.is_empty() {
        lines.push(line(
            shell,
            i18n::text(
                "feishu_sync.uploads",
                &[("count".to_owned(), push.upload.staged.len().to_string())],
                "Local files will be uploaded.",
            ),
        ));
    }
    lines
}

fn loss_text(kind: RichKind, count: usize) -> SharedString {
    let key = match kind {
        RichKind::Attachment => "feishu_sync.loss_attachment",
        RichKind::TableMedia => "feishu_sync.loss_table_media",
        RichKind::Whiteboard => "feishu_sync.loss_whiteboard",
        RichKind::Sheet => "feishu_sync.loss_sheet",
        RichKind::Bitable => "feishu_sync.loss_bitable",
        RichKind::SyncedBlock => "feishu_sync.loss_synced",
        RichKind::ChatCard => "feishu_sync.loss_chat_card",
        RichKind::Task => "feishu_sync.loss_task",
        RichKind::Comments => "feishu_sync.loss_comments",
    };
    i18n::text(key, &[("count".to_owned(), count.to_string())], key)
}

fn column(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap)).min_w_0()
}

fn line(shell: ShellTheme, text: SharedString) -> Div {
    div().text_size(px(shell.ui_font_size)).child(text)
}
