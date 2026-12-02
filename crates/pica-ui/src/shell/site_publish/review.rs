//! The preview and plan steps of the wizard: what was found offline and the
//! exact changes a publish would make.

use gpui::{AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, px};
use pica_publish::{Line, Notice};

use super::wizard::{PublishWizard, Step};
use crate::components::{Button, ButtonKind};
use crate::shell::site_export::issue_line;
use crate::{Theme, i18n};

const PAGE: usize = 25;

fn line(line: &Line) -> Div {
    match line {
        Line::Text(text) => div().child(text.clone()),
        Line::Message { key, args } => {
            let args: Vec<_> = args
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect();
            div().child(i18n::text(key, &args, key))
        }
    }
}

fn path_message(label: &str, path: &str) -> AnyElement {
    div()
        .child(i18n::text(
            label,
            &[("path".to_owned(), path.to_owned())],
            path,
        ))
        .into_any_element()
}

fn notice(notice: &Notice) -> AnyElement {
    match notice {
        Notice::Issue(issue) => issue_line(issue).into_any_element(),
        Notice::Hidden(path) => path_message("site_publish.hidden_path", path),
        Notice::Unmatched(path) => path_message("site_publish.unmatched_path", path),
    }
}

impl PublishWizard {
    fn disclosure(
        &self,
        index: usize,
        label: SharedString,
        count: usize,
        warning: bool,
        rows: impl Iterator<Item = AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let shell = Theme::current(cx).shell;
        let shown = self.disclosed[index];
        let mut group = div().flex().flex_col().gap(px(shell.gap));
        if count == 0 {
            return group.child(label);
        }
        let toggle = Button::new(("site-publish-disclosure", index))
            .kind(ButtonKind::Ghost)
            .label(i18n::text(
                if shown == 0 {
                    "site_publish.show_paths"
                } else {
                    "site_publish.hide_paths"
                },
                &[("group".to_owned(), label.to_string())],
                &label,
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.disclosed[index] = if this.disclosed[index] == 0 { PAGE } else { 0 };
                cx.notify();
            }));
        if warning {
            group = group.child(div().text_color(shell.danger).child(label));
        }
        group = group.child(div().child(toggle)).children(rows.take(shown));
        if shown > 0 && shown < count {
            group = group.child(
                div().child(
                    Button::new(("site-publish-more", index))
                        .kind(ButtonKind::Ghost)
                        .label(i18n::tr("site_publish.more"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.disclosed[index] += PAGE;
                            cx.notify();
                        })),
                ),
            );
        }
        group
    }

    pub(super) fn preview_view(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let Step::Preview(preview) = &self.step else {
            return body;
        };
        let mut body = body
            .child(i18n::text(
                "site_publish.local_counts",
                &[
                    ("pages".to_owned(), preview.pages.to_string()),
                    ("assets".to_owned(), preview.assets.to_string()),
                ],
                "Local website preview",
            ))
            .child(i18n::tr("site_publish.compare_explained"));
        let count = preview.notices.len();
        if count > 0 {
            let label = i18n::text(
                "site_publish.warnings",
                &[("count".to_owned(), count.to_string())],
                "Site preview warnings",
            );
            let rows = preview.notices.iter().map(notice);
            body = body.child(self.disclosure(0, label, count, false, rows, cx));
        }
        body
    }

    pub(super) fn plan_view(&self, body: Div, cx: &mut Context<Self>) -> (Div, Button) {
        let shell = Theme::current(cx).shell;
        let (Step::Plan(plan) | Step::ConfirmReplace(plan)) = &self.step else {
            return (body, Button::new("publish-site-send"));
        };
        let confirm = matches!(self.step, Step::ConfirmReplace(_));
        let mut body = body.child(
            div()
                .flex()
                .flex_col()
                .children(plan.destination.iter().map(line)),
        );
        if plan.replaces_history {
            body = body.child(
                div()
                    .text_color(shell.danger)
                    .child(i18n::tr("site_publish.replace_warning")),
            );
        }
        let groups = [
            ("site_publish.added", &plan.changes.added),
            ("site_publish.modified", &plan.changes.modified),
            ("site_publish.removed", &plan.changes.removed),
        ];
        for (index, (label, paths)) in groups.into_iter().enumerate() {
            let label = i18n::text(label, &[("count".to_owned(), paths.len().to_string())], "");
            let rows = paths
                .iter()
                .map(|path| div().child(path.clone()).into_any_element());
            body = body.child(self.disclosure(index + 1, label, paths.len(), index == 2, rows, cx));
        }
        if plan.changes.is_empty() {
            body = body.child(i18n::tr("site_publish.up_to_date"));
        }
        let button = Button::new("publish-site-send")
            .label(i18n::tr(if confirm {
                "site_publish.replace_publish"
            } else {
                "site_publish.publish"
            }))
            .kind(if confirm {
                ButtonKind::Danger
            } else {
                ButtonKind::Primary
            })
            .disabled(plan.changes.is_empty())
            .on_click(cx.listener(|this, _, window, cx| this.publish(window, cx)));
        (body, button)
    }
}
