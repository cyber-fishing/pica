//! The confirmation dialog of a Feishu sync: what would change, what is at
//! risk, and the one choice the user makes. Nothing here writes anything; the
//! buttons hand the decision back to the workbench.

use std::sync::Arc;

use gpui::{
    Context, Div, IntoElement, ParentElement as _, Render, SharedString, Styled as _, WeakEntity,
    Window, div, px,
};
use pica_lark::docx::{DocxPull, DocxPush};
use pica_lark::{DiffLine, PullKind, SyncRecord, line_diff};
use pica_workspace::DocumentId;

use super::diff::{CONTEXT_LINES, MAX_LINES, diff_view};
use super::review_text::{column, line, loss_lines, upload_lines};
use crate::components::{self, Button, Checkbox};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::theme::Theme;

/// What the dialog asks about.
#[derive(Clone)]
pub(super) enum Review {
    /// Apply the document's text (or a merge) to the note.
    Pull(Arc<DocxPull>),
    /// After a write, bring the note to Feishu's rendering of it.
    Rendering(Arc<DocxPull>),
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
    /// How the note changes when a pull is applied.
    lines: Vec<DiffLine>,
}

impl ReviewDialog {
    pub(super) fn new(
        review: Review,
        document: Option<DocumentId>,
        host: WeakEntity<WorkbenchView>,
    ) -> Self {
        let lines = match &review {
            Review::Pull(pull) | Review::Rendering(pull) => line_diff(
                &pull.local.rope.to_string(),
                &pull.result,
                CONTEXT_LINES,
                MAX_LINES,
            ),
            Review::Push(_) | Review::Unlink(_) => Vec::new(),
        };
        Self {
            review,
            document,
            host,
            acknowledged: false,
            lines,
        }
    }

    pub(super) fn title(review: &Review) -> SharedString {
        i18n::tr(match review {
            Review::Unlink(_) => "feishu_sync.unlink_title",
            _ => "feishu_sync.review_title",
        })
    }

    fn confirm(&self, window: &mut Window, cx: &mut Context<Self>) {
        components::close_dialog(window, cx);
        let (review, document) = (self.review.clone(), self.document);
        let _ = self.host.update(cx, |view, cx| {
            view.confirmed_feishu(review, document, window, cx);
        });
    }
}

impl Render for ReviewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut body = column(shell.space_md).child(line(shell, summary(&self.review)));
        if !self.lines.is_empty() {
            body = body.child(diff_view(shell, &self.lines));
        }
        if let Review::Push(push) = &self.review {
            body = body
                .children(loss_lines(shell, &push.losses))
                .children(upload_lines(shell, &push.upload));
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
        let (id, label, enabled) = match &self.review {
            Review::Pull(_) | Review::Rendering(_) => ("feishu-apply", "feishu_sync.apply", true),
            Review::Unlink(_) => ("feishu-unlink-confirm", "feishu_sync.unlink", true),
            Review::Push(push) => (
                "feishu-push-confirm",
                "feishu_sync.push_confirm",
                push.losses.is_empty() || self.acknowledged,
            ),
        };
        div()
            .flex()
            .justify_end()
            .gap(px(shell.space_sm))
            .child(
                Button::new("feishu-review-cancel")
                    .label(i18n::tr("feishu_sync.cancel"))
                    .on_click(|_, window, cx| components::close_dialog(window, cx)),
            )
            .child(
                Button::new(id)
                    .label(i18n::tr(label))
                    .primary()
                    .disabled(!enabled)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
            )
    }
}

fn summary(review: &Review) -> SharedString {
    match review {
        Review::Pull(pull) => i18n::tr(match pull.kind {
            PullKind::Pull => "feishu_sync.pull_summary",
            PullKind::Merge => "feishu_sync.merge_summary",
            PullKind::Converged => "feishu_sync.rebase_summary",
        }),
        Review::Rendering(_) => i18n::tr("feishu_sync.rendering_summary"),
        Review::Push(_) => i18n::tr("feishu_sync.push_summary"),
        Review::Unlink(_) => i18n::tr("feishu_sync.unlink_summary"),
    }
}
