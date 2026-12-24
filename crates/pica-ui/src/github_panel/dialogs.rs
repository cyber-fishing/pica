use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, CopyButton, Dialog, Progress,
    SegmentedControl, TextInput,
};

use crate::i18n;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::issue_line;

use super::state::{CreateRepoPending, DocsSiteStage, GitHubHostAction, GitHubHostState};
use super::view::{open_preview, open_site_or_notice};
use super::{CREATE_REPO_DIALOG_KEY, DOCS_SITE_DIALOG_KEY, LISTED_ISSUES};

impl GitHubHostState {
    pub(super) fn create_repo_dialog_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        let Some(dialog) = &self.create_repo_dialog else {
            return;
        };
        let kit = theme.kit();
        let locked = dialog.busy || matches!(dialog.pending, CreateRepoPending::Link { .. });
        let primary_label = match dialog.pending {
            CreateRepoPending::Idle => i18n::tr("github.create"),
            CreateRepoPending::ReplaceOrigin => i18n::tr("github.replace_origin"),
            CreateRepoPending::Link { .. } => i18n::tr("github.link_folder"),
        };
        let mut body = col()
            .gap(12.0)
            .child(
                col()
                    .gap(4.0)
                    .child(
                        text(i18n::tr("github.repository_name"))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(
                        TextInput::new(&self.create_repo_name)
                            .label(i18n::tr("github.repository_name"))
                            .width(None)
                            .disabled(locked)
                            .on_edit(move |s: &mut S| &mut access(s).create_repo_name)
                            .on_submit(move |s: &mut S, _: &mut Tx| access(s).submit_create_repo())
                            .build(&kit),
                    ),
            )
            .child(
                col()
                    .gap(4.0)
                    .child(
                        text(i18n::tr("github.description"))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(
                        TextInput::new(&self.create_repo_desc)
                            .label(i18n::tr("github.description"))
                            .placeholder(i18n::tr("github.description_placeholder"))
                            .width(None)
                            .disabled(locked)
                            .on_edit(move |s: &mut S| &mut access(s).create_repo_desc)
                            .on_submit(move |s: &mut S, _: &mut Tx| access(s).submit_create_repo())
                            .build(&kit),
                    ),
            )
            .child({
                let visibility_labels = [
                    i18n::tr("github.visibility_public"),
                    i18n::tr("github.visibility_private"),
                ];
                let selected = usize::from(dialog.private);
                col()
                    .gap(4.0)
                    .child(
                        text(i18n::tr("github.visibility"))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(
                        SegmentedControl::new(&visibility_labels, Some(selected))
                            .label(i18n::tr("github.visibility"))
                            .width(None)
                            .aria_disabled(locked)
                            .on_pick(move |s: &mut S, index: usize, _: &mut Tx| {
                                if !locked && let Some(d) = access(s).create_repo_dialog.as_mut() {
                                    d.private = index == 1;
                                }
                            })
                            .build(&kit)
                            .key("github-create-repo-visibility"),
                    )
            });

        if dialog.private {
            body = body.child(
                Callout::info()
                    .description(i18n::tr("github.private_repo_hint"))
                    .build(&kit),
            );
        }

        if let Some(error) = &dialog.error {
            body = body.child(
                Callout::danger()
                    .role("alert")
                    .description(crate::text_bounds::soft_break_unbreakable(error))
                    .build(&kit),
            );
        }

        let footer = row()
            .gap(8.0)
            .child(
                Button::new(i18n::tr("github.cancel"))
                    .disabled(dialog.busy)
                    .on_press(move |s: &mut S| access(s).close_create_repo())
                    .build(&kit)
                    .key("github-create-repo-cancel"),
            )
            .child(
                Button::new(primary_label)
                    .variant(if dialog.busy {
                        ButtonVariant::Loading
                    } else if matches!(dialog.pending, CreateRepoPending::ReplaceOrigin) {
                        ButtonVariant::Warning
                    } else {
                        ButtonVariant::Submit
                    })
                    .disabled(dialog.busy)
                    .on_press(move |s: &mut S| access(s).submit_create_repo())
                    .build(&kit)
                    .key("github-create-repo-submit"),
            );

        Dialog::new(CREATE_REPO_DIALOG_KEY, i18n::tr("github.create_repository"))
            .open(true)
            .width(460.0)
            .fit()
            .body_padded(true)
            .close_button(false)
            .close_disabled(dialog.busy)
            .on_close(move |s: &mut S| access(s).close_create_repo())
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
    }

    pub(super) fn docs_site_dialog_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        let Some(dialog) = &self.docs_dialog else {
            return;
        };
        let kit = theme.kit();
        let close_locked = matches!(
            dialog.stage,
            DocsSiteStage::PagesRecovery { busy: true, .. }
        );
        let (title, body, footer) = match &dialog.stage {
            DocsSiteStage::Preparing { detail, progress }
            | DocsSiteStage::Publishing { detail, progress } => {
                let body = col().gap(10.0).child(
                    Progress::new(*progress)
                        .label(detail.clone())
                        .show_value()
                        .build(&kit),
                );
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("tasks.cancel"))
                        .on_press(move |s: &mut S| access(s).close_docs_dialog())
                        .build(&kit)
                        .key("github-docs-cancel"),
                );
                (i18n::tr("github.publish_docs"), body, footer)
            }
            DocsSiteStage::Review(review) => {
                let preview = &review.preview;
                let local_preview = &review.local_preview;
                let error = &review.error;
                let mut body = col().gap(10.0);
                if preview.plan.removed > 0 {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::tr_fmt!("site_visibility.removed_warning", count => preview.plan.removed))
                            .build(&kit),
                    );
                }
                body = body.child(
                    text(i18n::tr_fmt!("github.docs_preview", pages => preview.built.pages, assets => preview.built.assets, address => &preview.address, repository => &preview.repository, added => preview.plan.added, modified => preview.plan.modified, removed => preview.plan.removed))
                    .font(theme.ui)
                    .color(theme.ink)
                    .wrap_anywhere(),
                );
                body = body.child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(i18n::tr_fmt!("site_visibility.not_published", count => preview.built.hidden))
                            .font(theme.detail)
                            .color(theme.muted),
                        )
                        .child(spacer())
                        .child(
                            Button::new(i18n::tr("site_visibility.manage"))
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut S| {
                                    access(s)
                                        .actions
                                        .push(GitHubHostAction::ManageSiteVisibility);
                                })
                                .build(&kit),
                        ),
                );
                if preview.creates_repository {
                    body = body.child(
                        Badge::new(i18n::tr_fmt!("github.docs_create_repository", repository => &preview.repository))
                        .variant(BadgeVariant::Accent)
                        .build(&kit),
                    );
                }
                if preview.enables_pages {
                    body = body.child(
                        Badge::new(i18n::tr_fmt!("github.docs_enable_pages", repository => &preview.repository))
                        .variant(BadgeVariant::Subtle)
                        .build(&kit),
                    );
                }
                if let Some(path) = &preview.root_conflict {
                    body = body.child(
                        Callout::info()
                            .description(i18n::tr_fmt!("github.docs_root_foreign", path => path))
                            .build(&kit),
                    );
                }
                if let Some(reason) = &preview.root_skipped {
                    body = body.child(
                        Callout::warning()
                            .description(
                                i18n::tr_fmt!("github.docs_root_skipped", reason => reason),
                            )
                            .build(&kit),
                    );
                }
                if !preview.built.unmatched.is_empty() {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::tr_fmt!("site_visibility.unmatched", count => preview.built.unmatched.len(), entries => &preview.built.unmatched.join(", ")))
                            .build(&kit),
                    );
                }
                if !preview.built.issues.is_empty() {
                    let mut issue_col = col().gap(4.0).child(
                        text(i18n::tr_fmt!("github.docs_warnings", count => preview.built.issues.len()))
                        .font(theme.detail)
                        .color(theme.warning),
                    );
                    for issue in preview.built.issues.iter().take(LISTED_ISSUES) {
                        issue_col = issue_col.child(
                            text(format!("• {}", issue_line(issue)))
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere(),
                        );
                    }
                    body = body.child(issue_col);
                }
                if let Some(err) = error {
                    body = body.child(
                        Callout::danger()
                            .description(crate::text_bounds::soft_break_unbreakable(err))
                            .build(&kit),
                    );
                }

                let mut footer = row().gap(8.0);
                if let Some(page) = local_preview.clone() {
                    footer = footer.child(
                        Button::new(i18n::tr("github.docs_preview_local"))
                            .variant(ButtonVariant::Ghost)
                            .on_press(move |s: &mut S, tx: &mut Tx| {
                                open_preview(access(s), &page, tx);
                            })
                            .build(&kit)
                            .key("github-docs-preview"),
                    );
                }
                footer = footer
                    .child(
                        Button::new(i18n::tr("github.docs_back_to_editor"))
                            .on_press(move |s: &mut S| access(s).close_docs_dialog())
                            .build(&kit)
                            .key("github-docs-cancel"),
                    )
                    .child(
                        Button::new(i18n::tr("github.docs_confirm"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| access(s).confirm_docs_publish())
                            .build(&kit)
                            .key("github-docs-confirm"),
                    );
                (i18n::tr("github.docs_reviewing"), body, footer)
            }
            DocsSiteStage::PagesRecovery { error, busy, .. } => {
                let body = col().gap(10.0).child(
                    Callout::warning()
                        .description(crate::text_bounds::soft_break_unbreakable(error))
                        .build(&kit),
                );
                let footer = row()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("github.close"))
                            .disabled(*busy)
                            .on_press(move |s: &mut S| access(s).close_docs_dialog())
                            .build(&kit)
                            .key("github-docs-close"),
                    )
                    .child(
                        Button::new(i18n::tr("github.docs_retry_pages"))
                            .variant(if *busy {
                                ButtonVariant::Loading
                            } else {
                                ButtonVariant::Submit
                            })
                            .disabled(*busy)
                            .on_press(move |s: &mut S| access(s).retry_docs_pages())
                            .build(&kit)
                            .key("github-docs-retry-pages"),
                    );
                (i18n::tr("github.docs_enabling_pages"), body, footer)
            }
            DocsSiteStage::Completed { url, repository } => {
                let open_url = url.clone();
                let body = col()
                    .gap(10.0)
                    .child(
                        Callout::success()
                            .title(crate::text_bounds::soft_break_unbreakable(repository))
                            .description(crate::text_bounds::soft_break_unbreakable(url))
                            .build(&kit),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .child(
                                CopyButton::new(url.clone())
                                    .show_label(true)
                                    .label(i18n::tr("github.copy_code"))
                                    .bind(&self.docs_url_copy_btn, move |s: &mut S| {
                                        &mut access(s).docs_url_copy_btn
                                    })
                                    .build(&kit),
                            )
                            .child(
                                Button::new(i18n::tr("github.docs_open_site"))
                                    .variant(ButtonVariant::Submit)
                                    .on_press(move |s: &mut S, tx: &mut Tx| {
                                        open_site_or_notice(access(s), &open_url, tx);
                                    })
                                    .build(&kit),
                            ),
                    );
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("github.close"))
                        .on_press(move |s: &mut S| access(s).close_docs_dialog())
                        .build(&kit)
                        .key("github-docs-close"),
                );
                (i18n::tr("github.publish_docs"), body, footer)
            }
            DocsSiteStage::Failed { message, context } => {
                let retry_ctx = context.clone();
                let body = col().gap(10.0).child(
                    Callout::danger()
                        .role("alert")
                        .description(crate::text_bounds::soft_break_unbreakable(message))
                        .build(&kit),
                );
                let footer = row()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("github.close"))
                            .on_press(move |s: &mut S| access(s).close_docs_dialog())
                            .build(&kit)
                            .key("github-docs-close"),
                    )
                    .child(
                        Button::new(i18n::tr("github.retry"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| {
                                access(s).begin_docs_prepare((*retry_ctx).clone())
                            })
                            .build(&kit)
                            .key("github-docs-retry"),
                    );
                (i18n::tr("github.publish_docs"), body, footer)
            }
        };

        Dialog::new(DOCS_SITE_DIALOG_KEY, title)
            .open(true)
            .width(540.0)
            .fit()
            .body_padded(true)
            .body_scrollable(true)
            .close_button(false)
            .close_disabled(close_locked)
            .on_close(move |s: &mut S| access(s).close_docs_dialog())
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
    }
}
