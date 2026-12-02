//! How the wizard looks: the step's body, any error and the footer buttons.

use gpui::{
    ClipboardItem, Context, Div, InteractiveElement as _, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use pica_publish::{ConfigError, FailureKind, PublishError};

use super::wizard::{PublishWizard, Step};
use crate::components::{self, Button, ButtonKind, ToastKind};
use crate::task_center::work;
use crate::{Theme, i18n};

impl PublishWizard {
    fn footer(&mut self, primary: Option<Button>, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let mut footer = div().flex().justify_end().gap(px(shell.gap));
        if self.pending.is_none() {
            footer = footer.children(self.back_button(cx));
        }
        footer = footer.child(
            Button::new("publish-site-cancel")
                .label(i18n::tr(if self.pending.is_some() {
                    "tasks.cancel"
                } else {
                    "documents.cancel"
                }))
                .on_click(cx.listener(|this, _, window, cx| {
                    let was_pushing = this
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.label == "site_publish.pushing");
                    this.cancel();
                    components::close_dialog(window, cx);
                    if was_pushing {
                        components::toast(
                            window,
                            cx,
                            ToastKind::Warning,
                            i18n::tr("publish_progress.upload_cancelled"),
                        );
                    }
                })),
        );
        footer.children(primary)
    }

    fn back_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        match &self.step {
            Step::Target => None,
            Step::Settings => (self.service.registry().iter().count() > 1).then(|| {
                Button::new("publish-site-change-target")
                    .label(i18n::tr("publish_center.change_target"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.error = None;
                        this.set_step(Step::Target);
                        cx.notify();
                    }))
            }),
            _ => Some(
                Button::new("publish-site-back")
                    .label(i18n::tr("site_publish.back"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.error = None;
                        this.set_step(Step::Settings);
                        cx.notify();
                    })),
            ),
        }
    }

    fn target_list(&self, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let mut list = div().flex().flex_col().gap(px(shell.space_sm));
        for (index, target) in self.service.registry().iter().enumerate() {
            let kind = target.kind();
            list = list.child(
                Button::new(("publish-target", index))
                    .label(i18n::tr(target.name()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(kind, None, window, cx);
                        cx.notify();
                    })),
            );
        }
        list
    }

    fn settings_primary(&self, cx: &mut Context<Self>) -> Button {
        if self.offline_preview() {
            Button::new("publish-site-preview")
                .label(i18n::tr(if self.remembered {
                    "site_publish.preview_again"
                } else {
                    "site_publish.preview"
                }))
                .kind(ButtonKind::Primary)
                .on_click(cx.listener(|this, _, window, cx| this.preview(window, cx)))
        } else {
            Button::new("publish-site-compare")
                .label(i18n::tr("site_publish.compare"))
                .kind(ButtonKind::Primary)
                .on_click(cx.listener(|this, _, window, cx| this.compare(window, cx)))
        }
    }

    /// "Copy sign-in command" when the destination needs a sign-in and the
    /// target knows a command for it.
    fn auth_hint(&self) -> Option<Div> {
        if self.error.as_ref()?.kind() != FailureKind::NeedsAuthentication {
            return None;
        }
        let values = match &self.step {
            Step::Plan(plan) | Step::ConfirmReplace(plan) => &plan.values,
            Step::Preview(preview) => &preview.values,
            _ => return None,
        };
        let target = self.service.registry().get(self.kind.as_deref()?)?;
        let command = target.sign_in_command(values)?;
        Some(
            div().child(
                Button::new("publish-site-copy-auth-command")
                    .kind(ButtonKind::Ghost)
                    .label(i18n::tr("site_publish.copy_auth"))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    }),
            ),
        )
    }
}

impl PublishWizard {
    /// The current step's body and its primary button.
    fn step_view(&self, body: Div, cx: &mut Context<Self>) -> (Div, Option<Button>) {
        let shell = Theme::current(cx).shell;
        if let Some(pending) = &self.pending {
            let detail = div()
                .text_color(shell.text_muted)
                .text_size(px(shell.ui_font_size_small))
                .child(pending.status.detail());
            return (body.child(i18n::tr(pending.label)).child(detail), None);
        }
        match &self.step {
            Step::Target => (body.child(self.target_list(cx)), None),
            Step::Settings => (
                body.child(self.form_view(cx)),
                Some(self.settings_primary(cx)),
            ),
            Step::Preview(_) => (
                self.preview_view(body, cx),
                Some(
                    Button::new("publish-site-compare")
                        .label(i18n::tr("site_publish.compare"))
                        .kind(ButtonKind::Primary)
                        .on_click(cx.listener(|this, _, window, cx| this.compare(window, cx))),
                ),
            ),
            Step::Plan(_) | Step::ConfirmReplace(_) => {
                let (view, button) = self.plan_view(body, cx);
                (view, Some(button))
            }
        }
    }

    /// The failed step and why it failed, with a hint where one helps.
    fn error_view(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let Some(error) = &self.error else {
            return body;
        };
        let failed = self.failed_step.map(|(label, status)| {
            div()
                .text_color(shell.text_muted)
                .text_size(px(shell.ui_font_size_small))
                .child(format!("{} · {}", i18n::tr(label), status.detail()))
        });
        body.children(failed)
            .child(div().text_color(shell.danger).child(error_text(error)))
            .children(self.auth_hint())
    }
}

impl Render for PublishWizard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let body = div().flex().flex_col().gap(px(shell.space_sm));
        let (body, primary) = self.step_view(body, cx);
        let body = self.error_view(body, cx);
        let footer = self.footer(primary, cx);
        let height = (f32::from(window.viewport_size().height) - 160.0).max(120.0);
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .child(
                div()
                    .id("publish-site-body")
                    .max_h(px(height))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(footer)
    }
}

/// The message of a failure, by its kind; only errors of the publish layer
/// itself are named, never a target's own.
pub(super) fn error_text(error: &PublishError) -> SharedString {
    match (error.kind(), error) {
        (FailureKind::UploadTimedOut(duration), _) => work::push_timeout(duration),
        (FailureKind::TimedOut(duration), _) => work::git_timeout(duration),
        (FailureKind::NeedsPreview, _) => i18n::tr("site_publish.stale"),
        (FailureKind::NeedsAuthentication, _) => i18n::tr("site_publish.auth"),
        (FailureKind::Rejected, _) => i18n::tr("site_publish.diverged"),
        (FailureKind::CredentialsInAddress, _) => i18n::tr("site_publish.credentials"),
        (_, PublishError::NoOrigin) => i18n::tr("site_publish.no_origin"),
        (_, PublishError::Config(ConfigError::InvalidUrl { .. })) => {
            i18n::tr("site_publish.invalid_site_address")
        }
        _ => i18n::text(
            "site_publish.failed",
            &[("error".to_owned(), error.to_string())],
            "Publishing failed",
        ),
    }
}
