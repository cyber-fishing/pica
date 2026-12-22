use std::sync::Arc;

use rune::{El, Tx, col, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Dialog, SegmentedControl,
    Spinner,
};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;

use super::super::state::{GitHubHostAction, GitHubHostState};
use super::tab_files::tab_files_view;
use super::tab_git::tab_git_view;
use super::tab_sites::tab_sites_view;
use super::tab_sync::tab_sync_view;
use super::{GITHUB_MANAGER_DIALOG_KEY, ManagerBanner, ManagerTab, PendingConfirm};

impl GitHubHostState {
    /// Renders the unified 4-tab GitHub Manager dialog when open.
    pub(crate) fn manager_dialog_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        if !self.manager.is_open() {
            return;
        }
        let kit = theme.kit();
        let mgr = &self.manager;

        let mut body = col().w_full().min_w(0.0).gap(12.0);

        if !self.github_manager_enabled {
            body = body.child(
                Callout::warning()
                    .description(i18n::tr("github_manager.plugin_disabled"))
                    .build(&kit),
            );
        } else {
            // Unified account-wide summary bar + quick actions.
            let mut header_bar = row()
                .w_full()
                .min_w(0.0)
                .center_y()
                .justify_between()
                .gap(8.0)
                .flex_wrap()
                .child(
                    text(i18n::tr("github_manager.subtitle"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_in_row(),
                );
            let mut header_actions = row().min_w(0.0).shrink().center_y().gap(8.0).flex_wrap();
            if let Some(user) = self.account.user() {
                header_actions = header_actions.child(
                    Badge::new(format!("@{}", user.login))
                        .variant(BadgeVariant::Accent)
                        .build(&kit),
                );
                if mgr.repos_loaded {
                    header_actions = header_actions.child(
                        Badge::new(format!("{} repos", mgr.repos.len()))
                            .variant(BadgeVariant::Subtle)
                            .build(&kit),
                    );
                }
                header_actions = header_actions.child(
                    Button::new(i18n::tr("github.create_repository"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S| {
                            access(s)
                                .actions
                                .push(GitHubHostAction::OpenCreateRepoRequested);
                        })
                        .build(&kit)
                        .key("gh-mgr-create-repo"),
                );
            }
            let loading_any = mgr.busy
                || mgr.repos_loading
                || mgr.sites_loading
                || mgr.files_loading
                || mgr.git_loading;
            if loading_any {
                header_actions = header_actions
                    .child(Spinner::new().size(13.0).build(&kit))
                    .child(
                        text(i18n::tr("github_manager.loading"))
                            .font(theme.caption)
                            .color(theme.muted),
                    );
            }
            header_actions = header_actions.child(
                Button::new(i18n::tr("github_manager.refresh"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        let svc = Arc::clone(&gh.service);
                        gh.manager.refresh_current_tab(svc);
                    })
                    .build(&kit)
                    .key("gh-mgr-refresh"),
            );
            header_bar = header_bar.child(header_actions);
            body = body.child(header_bar);

            // 4-tab SegmentedControl switcher.
            let tab_labels: Vec<String> = ManagerTab::ALL.iter().map(|t| t.label()).collect();
            let tab_control = SegmentedControl::new(&tab_labels, Some(mgr.tab.index()))
                .label(i18n::tr("github_manager.title"))
                .width(None)
                .on_pick(move |s: &mut S, idx: usize, _: &mut Tx| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.select_tab(ManagerTab::from_index(idx), svc);
                })
                .build(&kit)
                .key("gh-mgr-tabs");
            body = body.child(tab_control);

            // Transient notice / error banner.
            if let Some(banner) = &mgr.banner {
                let callout = match banner {
                    ManagerBanner::Success(msg) => Callout::success()
                        .description(crate::text_bounds::soft_break_unbreakable(msg))
                        .build(&kit),
                    ManagerBanner::Info(msg) => Callout::info()
                        .description(crate::text_bounds::soft_break_unbreakable(msg))
                        .build(&kit),
                    ManagerBanner::Warning(msg) => Callout::warning()
                        .description(crate::text_bounds::soft_break_unbreakable(msg))
                        .build(&kit),
                    ManagerBanner::Error(msg) => Callout::danger()
                        .role("alert")
                        .description(crate::text_bounds::soft_break_unbreakable(msg))
                        .build(&kit),
                };
                body = body.child(callout);
            }

            // Inline confirmation bar for destructive operations.
            if let Some(confirm) = &mgr.confirm {
                body = body.child(confirm_bar_view(confirm, mgr.busy, theme, access));
            }

            // Active tab body (note: Sync & Git work locally even if signed out; Sites & Files require GitHub auth).
            let tab_body = match mgr.tab {
                ManagerTab::Sites => {
                    if !self.is_signed_in() {
                        signed_out_notice_view(theme, access)
                    } else {
                        tab_sites_view(self, theme, access)
                    }
                }
                ManagerTab::Files => {
                    if !self.is_signed_in() {
                        signed_out_notice_view(theme, access)
                    } else {
                        tab_files_view(self, theme, access)
                    }
                }
                ManagerTab::Sync => tab_sync_view(self, theme, access),
                ManagerTab::Git => tab_git_view(self, theme, access),
            };
            body = body.child(tab_body);
        }

        let footer = row().gap(8.0).child(
            Button::new(i18n::tr("github_manager.close"))
                .on_press(move |s: &mut S| access(s).manager.close())
                .build(&kit)
                .key("gh-mgr-close"),
        );

        Dialog::new(GITHUB_MANAGER_DIALOG_KEY, i18n::tr("github_manager.title"))
            .open(true)
            .width(920.0)
            .fit()
            .body_padded(true)
            .body_scrollable(true)
            .on_close(move |s: &mut S| access(s).manager.close())
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
    }
}

fn signed_out_notice_view<S: 'static, F>(theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    crate::ui_kit::sunken_card(theme)
        .gap(10.0)
        .child(
            text(i18n::tr("github_manager.not_signed_in"))
                .font(theme.heading_sm)
                .color(theme.ink),
        )
        .child(
            text(i18n::tr("github_manager.sign_in_prompt"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(
            row().child(
                Button::new(i18n::tr("github.sign_in"))
                    .variant(ButtonVariant::Submit)
                    .on_press(move |s: &mut S| access(s).start_sign_in(None))
                    .build(&kit)
                    .key("gh-mgr-sign-in"),
            ),
        )
}

fn confirm_bar_view<S: 'static, F>(
    confirm: &PendingConfirm,
    busy: bool,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let prompt = match confirm {
        PendingConfirm::DisablePages { owner, name } => format!(
            "{} ({owner}/{name})",
            i18n::tr("github_manager.sites_confirm_disable_pages")
        ),
        PendingConfirm::DeleteSite { label, .. } => format!(
            "{} ({label})",
            i18n::tr("github_manager.sites_confirm_delete_site")
        ),
        PendingConfirm::DeleteSiteFile { path, .. } => format!(
            "{} ({path})",
            i18n::tr("github_manager.sites_confirm_delete_file")
        ),
        PendingConfirm::DeleteRepoFile { path, .. } => format!(
            "{} ({path})",
            i18n::tr("github_manager.files_confirm_delete")
        ),
        PendingConfirm::DeleteBranch { name } => {
            i18n::tr_fmt!("github_manager.git_confirm_delete_branch", branch => name)
        }
        PendingConfirm::RevertCommit { short_sha, .. } => format!(
            "{} ({short_sha})",
            i18n::tr("github_manager.git_confirm_revert")
        ),
    };

    crate::ui_kit::sunken_card(theme)
        .key("gh-mgr-confirm-bar")
        .gap(8.0)
        .child(
            Callout::warning()
                .description(crate::text_bounds::soft_break_unbreakable(&prompt))
                .build(&kit),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new(i18n::tr("github_manager.cancel"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(move |s: &mut S| access(s).manager.confirm = None)
                        .build(&kit)
                        .key("gh-mgr-confirm-cancel"),
                )
                .child(
                    Button::new(i18n::tr("github_manager.confirm"))
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(move |s: &mut S| {
                            let gh = access(s);
                            let svc = Arc::clone(&gh.service);
                            gh.manager.confirm_pending(svc);
                        })
                        .build(&kit)
                        .key("gh-mgr-confirm-accept"),
                ),
        )
}
