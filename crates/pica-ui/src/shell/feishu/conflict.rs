//! Block-by-block review of a sync conflict: each region both sides changed
//! is shown with both versions, and the user keeps one side per block. Edits
//! only one side made are always kept; the note's previous text is retained
//! as a recovery copy when the result is applied.

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
    px,
};
use pica_lark::docx::{DocxConflict, Keep};
use pica_workspace::DocumentId;

use super::review_text::{column, line};
use crate::components::{self, Button, SegmentedControl};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::theme::{ShellTheme, Theme};

/// Lines of each side shown per block.
const PREVIEW_LINES: usize = 8;

pub(super) struct ConflictDialog {
    conflict: Arc<DocxConflict>,
    document: DocumentId,
    host: WeakEntity<WorkbenchView>,
    choices: Vec<Keep>,
}

impl WorkbenchView {
    pub(super) fn review_feishu_conflict(
        &mut self,
        conflict: Arc<DocxConflict>,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if components::has_dialog(window, cx) {
            return;
        }
        let host = cx.weak_entity();
        let choices = vec![Keep::Local; conflict.blocks.len()];
        let dialog = cx.new(|_| ConflictDialog {
            conflict,
            document,
            host,
            choices,
        });
        let title = i18n::tr("feishu_sync.review_title");
        components::open_content_dialog(window, cx, title, dialog.into(), |_, _| {});
    }
}

impl ConflictDialog {
    fn apply(&mut self, choices: Option<Keep>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(keep) = choices {
            self.choices.fill(keep);
        }
        components::close_dialog(window, cx);
        let (conflict, document) = (Arc::clone(&self.conflict), self.document);
        let chosen = self.choices.clone();
        let _ = self.host.update(cx, |view, cx| {
            view.resolve_feishu_conflict(&conflict, &chosen, document, window, cx);
        });
    }

    fn block(&self, index: usize, shell: ShellTheme, cx: &mut Context<Self>) -> Div {
        let block = &self.conflict.blocks[index];
        let selected = usize::from(self.choices[index] == Keep::Remote);
        let view = cx.entity();
        let control = SegmentedControl::new(("feishu-block", index))
            .option(i18n::tr("feishu_sync.block_local"))
            .option(i18n::tr("feishu_sync.block_remote"))
            .selected(selected)
            .on_change(move |choice, _, cx| {
                view.update(cx, |this, cx| {
                    this.choices[index] = if choice == 1 {
                        Keep::Remote
                    } else {
                        Keep::Local
                    };
                    cx.notify();
                });
            });
        column(shell.space_xs)
            .debug_selector(|| "feishu-conflict-block".to_owned())
            .child(line(shell, block_title(index)))
            .child(side(
                shell,
                i18n::tr("feishu_sync.block_local"),
                &block.local,
            ))
            .child(side(
                shell,
                i18n::tr("feishu_sync.block_remote"),
                &block.remote,
            ))
            .child(control)
    }
}

impl Render for ConflictDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let summary = i18n::text(
            "feishu_sync.conflict_summary",
            &[("count".to_owned(), self.conflict.blocks.len().to_string())],
            "Both sides changed the same lines.",
        );
        let blocks: Vec<Div> = (0..self.conflict.blocks.len())
            .map(|index| self.block(index, shell, cx))
            .collect();
        let button =
            |id: &'static str, key: &'static str, keep: Option<Keep>, cx: &mut Context<Self>| {
                Button::new(id)
                    .label(i18n::tr(key))
                    .on_click(cx.listener(move |this, _, window, cx| this.apply(keep, window, cx)))
            };
        column(shell.space_md)
            .child(line(shell, summary))
            .child(
                div()
                    .id("feishu-conflict-blocks")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .child(column(shell.space_md).children(blocks)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(shell.space_sm))
                    .child(
                        Button::new("feishu-review-cancel")
                            .label(i18n::tr("feishu_sync.cancel"))
                            .on_click(|_, window, cx| components::close_dialog(window, cx)),
                    )
                    .child(button(
                        "feishu-keep-local",
                        "feishu_sync.keep_local",
                        Some(Keep::Local),
                        cx,
                    ))
                    .child(button(
                        "feishu-keep-remote",
                        "feishu_sync.keep_remote",
                        Some(Keep::Remote),
                        cx,
                    ))
                    .child(
                        button(
                            "feishu-conflict-apply",
                            "feishu_sync.conflict_apply",
                            None,
                            cx,
                        )
                        .primary(),
                    ),
            )
    }
}

fn block_title(index: usize) -> SharedString {
    i18n::text(
        "feishu_sync.conflict_block",
        &[("number".to_owned(), (index + 1).to_string())],
        "Region",
    )
}

fn side(shell: ShellTheme, label: SharedString, text: &str) -> Div {
    let mut shown: Vec<&str> = text.lines().take(PREVIEW_LINES).collect();
    if text.lines().nth(PREVIEW_LINES).is_some() {
        shown.push("…");
    }
    column(0.)
        .p(px(shell.space_xs))
        .rounded(px(shell.radius_sm))
        .bg(shell.chrome_background)
        .child(
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(label),
        )
        .children(
            shown
                .into_iter()
                .map(|text| line(shell, SharedString::from(text.to_owned()))),
        )
}
