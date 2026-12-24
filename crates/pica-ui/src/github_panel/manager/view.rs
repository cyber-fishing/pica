use std::sync::Arc;

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, Dialog, SegmentedControl, Spinner};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;

use super::super::state::GitHubHostState;
use super::tab_files::tab_files_view;
use super::tab_sites::tab_sites_view;
use super::tab_sync::tab_sync_view;
use super::{GITHUB_MANAGER_DIALOG_KEY, ManagerBanner, ManagerTab, PendingConfirm};

impl GitHubHostState {
    /// Renders the GitHub Manager dialog when open.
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
        // Pickers and menus go above the dialog that contains their triggers.
        let mut popups = Vec::new();
        // The scrolling body clips at its edge; leave room for control outlines.
        let mut body = col().w_full().min_w(0.0).px(2.0).py(2.0).gap(14.0);

        if self.github_manager_enabled {
            body = body.child(self.manager_tabs_view(theme, access));
            if let Some(banner) = &mgr.banner {
                body = body.child(banner_view(banner, theme));
            }
            // Sync works on local folders, so only the other tabs need an account.
            let tab_body = match mgr.tab {
                ManagerTab::Sync => tab_sync_view(self, theme, &mut popups, access),
                _ if !self.is_signed_in() => signed_out_notice_view(theme, access),
                ManagerTab::Files => tab_files_view(self, theme, &mut popups, access),
                ManagerTab::Sites => tab_sites_view(self, theme, &mut popups, access),
            };
            body = body.child(tab_body);
        } else {
            body = body.child(
                Callout::warning()
                    .description(i18n::tr("github_manager.plugin_disabled"))
                    .build(&kit),
            );
        }

        let footer = match &mgr.confirm {
            Some(confirm) => confirm_footer_view(confirm, mgr.busy, theme, access),
            None => row()
                .w_full()
                .center_y()
                .gap(8.0)
                .children(self.account.user().map(|user| {
                    text(format!("@{}", user.login))
                        .font(theme.detail)
                        .color(theme.muted)
                }))
                .child(spacer())
                .child(
                    Button::new(i18n::tr("github_manager.close"))
                        .on_press(move |s: &mut S| access(s).manager.dismiss())
                        .build(&kit)
                        .key("gh-mgr-close"),
                ),
        };

        Dialog::new(GITHUB_MANAGER_DIALOG_KEY, i18n::tr("github_manager.title"))
            .open(true)
            .width(860.0)
            .fit()
            .body_padded(true)
            .body_scrollable(true)
            .close_button(false)
            .close_disabled(mgr.busy)
            .on_close(move |s: &mut S| access(s).manager.dismiss())
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
        overlays.append(&mut popups);
    }

    fn manager_tabs_view<S: 'static, F>(&self, theme: WorkbenchTheme, access: F) -> El
    where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        let kit = theme.kit();
        let mgr = &self.manager;
        let labels: Vec<String> = ManagerTab::ALL.iter().map(|t| t.label()).collect();
        let loading = mgr.busy
            || match mgr.tab {
                ManagerTab::Sync => mgr.git_loading,
                ManagerTab::Files => mgr.repos_loading || mgr.files_loading,
                ManagerTab::Sites => mgr.sites_loading,
            };
        row()
            .w_full()
            .min_w(0.0)
            .center_y()
            .gap(8.0)
            .child(
                SegmentedControl::new(&labels, Some(mgr.tab.index()))
                    .label(i18n::tr("github_manager.title"))
                    .width(Some(330.0))
                    .on_pick(move |s: &mut S, idx: usize, _: &mut Tx| {
                        let gh = access(s);
                        let svc = Arc::clone(&gh.service);
                        gh.manager.select_tab(ManagerTab::from_index(idx), svc);
                    })
                    .build(&kit)
                    .key("gh-mgr-tabs"),
            )
            .child(spacer())
            .children(loading.then(|| Spinner::new().size(13.0).build(&kit)))
            .child(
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
            )
    }
}

fn banner_view(banner: &ManagerBanner, theme: WorkbenchTheme) -> El {
    let (callout, message) = match banner {
        ManagerBanner::Success(msg) => (Callout::success(), msg),
        ManagerBanner::Info(msg) => (Callout::info(), msg),
        ManagerBanner::Warning(msg) => (Callout::warning(), msg),
        ManagerBanner::Error(msg) => (Callout::danger().role("alert"), msg),
    };
    callout
        .description(crate::text_bounds::soft_break_unbreakable(message))
        .build(&theme.kit())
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

/// The question and the label of the button that answers it with "yes".
fn confirm_text(confirm: &PendingConfirm) -> (String, String) {
    let about = |key: &str, subject: &str| format!("{} ({subject})", i18n::tr(key));
    match confirm {
        PendingConfirm::DiscardDraft(_) => (
            i18n::tr("github_manager.files_confirm_discard"),
            i18n::tr("github_manager.files_discard"),
        ),
        PendingConfirm::ReplaceLocalFile { path } => (
            about("github_manager.files_confirm_replace", path),
            i18n::tr("github_manager.files_replace"),
        ),
        PendingConfirm::DisablePages { owner, name } => (
            about(
                "github_manager.sites_confirm_disable_pages",
                &format!("{owner}/{name}"),
            ),
            i18n::tr("github_manager.sites_disable_pages"),
        ),
        PendingConfirm::DeleteSite { label, .. } => (
            about("github_manager.sites_confirm_delete_site", label),
            i18n::tr("github_manager.sites_delete_site"),
        ),
        PendingConfirm::DeleteSiteFile { path, .. } => (
            about("github_manager.sites_confirm_delete_file", path),
            i18n::tr("github_manager.sites_delete_file"),
        ),
        PendingConfirm::DeleteRepoFile { path, .. } => (
            about("github_manager.files_confirm_delete", path),
            i18n::tr("github_manager.files_delete"),
        ),
        PendingConfirm::DeleteBranch { name } => (
            i18n::tr_fmt!("github_manager.git_confirm_delete_branch", branch => name),
            i18n::tr("github_manager.git_delete_branch"),
        ),
        PendingConfirm::RevertCommit { short_sha, .. } => (
            about("github_manager.git_confirm_revert", short_sha),
            i18n::tr("github_manager.git_revert"),
        ),
    }
}

fn confirm_footer_view<S: 'static, F>(
    confirm: &PendingConfirm,
    busy: bool,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let (prompt, accept) = confirm_text(confirm);
    row()
        .key("gh-mgr-confirm-bar")
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(8.0)
        .child(
            text(prompt)
                .role("alert")
                .font(theme.ui)
                .color(theme.ink)
                .wrap_in_row()
                .grow(1.0),
        )
        .child(
            Button::new(i18n::tr("github_manager.cancel"))
                .variant(ButtonVariant::Ghost)
                .disabled(busy)
                .on_press(move |s: &mut S| access(s).manager.confirm = None)
                .build(&kit)
                .key("gh-mgr-confirm-cancel"),
        )
        .child(
            Button::new(accept)
                .variant(ButtonVariant::Danger)
                .disabled(busy)
                .on_press(move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.confirm_pending(svc);
                })
                .build(&kit)
                .key("gh-mgr-confirm-accept"),
        )
}
