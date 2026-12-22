use std::time::Instant;

use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, Callout, ControlSize, CopyButton, IconButton, IconButtonVariant, Menu,
    MenuItem, Placement, Spinner,
};

use crate::i18n;
use crate::theme::WorkbenchTheme;

use super::repo_link::{
    explain_account_error, format_countdown, initials, is_https_link, is_site_link, menu_header,
};
use super::state::{
    AccountState, GitHubHostAction, GitHubHostState, GitHubNotice, GitHubNoticeKind,
    SignInDialogPhase,
};
use super::{
    ACCOUNT_BUTTON_KEY, ACCOUNT_MENU_KEY, ICON_GITHUB, MANAGE_ACCESS_URL, SIGN_IN_DIALOG_KEY,
};

impl GitHubHostState {
    // -----------------------------------------------------------------------
    // Desktop UI rendering
    // -----------------------------------------------------------------------

    #[cfg(test)]
    pub(crate) fn activity_button_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Copy + 'static,
    {
        self.activity_button_view_for_window(None, theme, overlays, access)
    }

    /// Renders the Activity Bar account button (avatar initials circle + dropdown menu),
    /// scoping the dropdown menu to the window that clicked it (#556).
    pub(crate) fn activity_button_view_for_window<S: 'static, F>(
        &self,
        menu_visible_in_window: Option<bool>,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Copy + 'static,
    {
        let menu_open = self.menu_open && menu_visible_in_window.unwrap_or(true);
        let kit = theme.kit();
        match &self.account {
            AccountState::SignedIn(user) | AccountState::MemoryOnlyWarning(user) => {
                let is_memory = matches!(self.account, AccountState::MemoryOnlyWarning(_));
                let badge = initials(&user.login);
                let tooltip = i18n::tr_fmt!("github.signed_in_as", login => &user.login);
                let trigger =
                    crate::ui_kit::button_base(ACCOUNT_BUTTON_KEY, tooltip.clone(), theme)
                        .help(tooltip)
                        .size(28.0, 28.0)
                        .radius(14.0)
                        .fill(if is_memory {
                            theme.warning
                        } else {
                            theme.accent
                        })
                        .center()
                        .child(text(badge).font(theme.caption_strong).color(theme.paper))
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            let gh = access(s);
                            gh.set_owner_window(
                                tx.window_key().unwrap_or(crate::state::MAIN_WINDOW_KEY),
                            );
                            gh.menu_open = !gh.menu_open;
                        });

                let mut menu = Menu::new(ACCOUNT_MENU_KEY)
                    .label(i18n::tr("settings.plugin_github"))
                    .trigger(trigger)
                    .placement(Placement::RightEnd)
                    .open(menu_open)
                    .on_close(move |s: &mut S| access(s).menu_open = false)
                    .group_label(menu_header(user));

                if is_memory {
                    menu = menu.custom(
                        el().px(8.0).py(4.0).child(
                            text(i18n::tr("github.not_persistent"))
                                .font(theme.detail)
                                .color(theme.warning)
                                .wrap_anywhere(),
                        ),
                    );
                }

                menu = menu.separator();

                if self.github_manager_enabled {
                    menu = menu.item(
                        MenuItem::new(i18n::tr("github.open_manager"))
                            .key("github-menu-open-manager")
                            .on_select(move |s: &mut S| {
                                let gh = access(s);
                                gh.menu_open = false;
                                gh.actions.push(GitHubHostAction::OpenManagerRequested);
                            }),
                    );
                }

                menu = menu.item(
                    MenuItem::new(i18n::tr("github.create_repository"))
                        .key("github-menu-create-repo")
                        .on_select(move |s: &mut S| {
                            let gh = access(s);
                            gh.menu_open = false;
                            gh.actions.push(GitHubHostAction::OpenCreateRepoRequested);
                        }),
                );

                if self.site_publishing_enabled {
                    menu = menu.item(
                        MenuItem::new(i18n::tr("github.publish_docs"))
                            .key("github-menu-publish-docs")
                            .on_select(move |s: &mut S| {
                                let gh = access(s);
                                gh.menu_open = false;
                                gh.actions.push(GitHubHostAction::OpenPublishDocsRequested);
                            }),
                    );
                }

                menu.separator()
                    .item(
                        MenuItem::new(i18n::tr("github.manage_access"))
                            .key("github-menu-manage-access")
                            .on_select_tx(move |s: &mut S, tx: &mut Tx| {
                                let gh = access(s);
                                gh.menu_open = false;
                                open_https_or_notice(gh, MANAGE_ACCESS_URL, tx);
                            }),
                    )
                    .item(
                        MenuItem::new(i18n::tr("github.menu_sign_out"))
                            .key("github-menu-sign-out")
                            .danger(true)
                            .on_select(move |s: &mut S| access(s).sign_out()),
                    )
                    .build(&kit, overlays)
            }
            AccountState::Unreadable => {
                let trigger = crate::ui_kit::button_base(
                    ACCOUNT_BUTTON_KEY,
                    i18n::tr("github.unreadable"),
                    theme,
                )
                .help(i18n::tr("github.unreadable"))
                .size(34.0, 34.0)
                .center()
                .radius(6.0)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    let gh = access(s);
                    gh.set_owner_window(tx.window_key().unwrap_or(crate::state::MAIN_WINDOW_KEY));
                    gh.menu_open = !gh.menu_open;
                })
                .child(icon(&ICON_GITHUB, 16.0).color(theme.warning));
                Menu::new(ACCOUNT_MENU_KEY)
                    .label(i18n::tr("github.sign_in"))
                    .trigger(trigger)
                    .placement(Placement::RightEnd)
                    .open(menu_open)
                    .on_close(move |s: &mut S| access(s).menu_open = false)
                    .group_label(i18n::tr("github.unreadable"))
                    .separator()
                    .item(
                        MenuItem::new(i18n::tr("github.restore_saved"))
                            .key("github-menu-restore")
                            .on_select(move |s: &mut S| {
                                let gh = access(s);
                                gh.menu_open = false;
                                gh.restore_saved(false);
                            }),
                    )
                    .item(
                        MenuItem::new(i18n::tr("github.menu_sign_in_again"))
                            .key("github-menu-sign-in-again")
                            .on_select(move |s: &mut S| access(s).start_sign_in(None)),
                    )
                    .build(&kit, overlays)
            }
            AccountState::SignedOut | AccountState::Restoring => IconButton::new(&ICON_GITHUB)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .label(i18n::tr("github.sign_in"))
                .help(i18n::tr("github.sign_in"))
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    let gh = access(s);
                    gh.set_owner_window(tx.window_key().unwrap_or(crate::state::MAIN_WINDOW_KEY));
                    gh.start_sign_in(None);
                })
                .build(&kit)
                .key(ACCOUNT_BUTTON_KEY),
        }
    }

    /// Pushes the single highest-priority open GitHub modal dialog into `overlays`.
    pub(crate) fn overlays_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        if self.sign_in_dialog.is_some() {
            self.sign_in_dialog_view(theme, overlays, access);
        } else if self.create_repo_dialog.is_some() {
            self.create_repo_dialog_view(theme, overlays, access);
        } else if self.docs_dialog.is_some() {
            self.docs_site_dialog_view(theme, overlays, access);
        } else if self.manager.is_open() {
            self.manager_dialog_view(theme, overlays, access);
        }
    }

    fn sign_in_dialog_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        let Some(dialog) = &self.sign_in_dialog else {
            return;
        };
        let kit = theme.kit();
        let memory_only = self.service.persistent() == Some(false);
        let (body, footer) = match &dialog.phase {
            SignInDialogPhase::RequestingCode => {
                let body = row()
                    .gap(10.0)
                    .center_y()
                    .child(Spinner::new().size(16.0).build(&kit))
                    .child(
                        text(i18n::tr("github.requesting_code"))
                            .font(theme.ui)
                            .color(theme.ink),
                    );
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("github.cancel"))
                        .on_press(move |s: &mut S| access(s).cancel_sign_in())
                        .build(&kit),
                );
                (body, footer)
            }
            SignInDialogPhase::WaitingForUser { code, deadline } => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let countdown = format_countdown(remaining);
                let uri = code.verification_uri.clone();
                let mut body = col()
                    .gap(12.0)
                    .child(
                        text(i18n::tr("github.enter_code"))
                            .font(theme.ui)
                            .color(theme.muted),
                    )
                    .child(
                        crate::ui_kit::sunken_card(theme)
                            .key("github-user-code")
                            .px(16.0)
                            .py(10.0)
                            .radius(8.0)
                            .child(
                                text(code.user_code.clone())
                                    .font(theme.title.mono())
                                    .color(theme.ink),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .flex_wrap()
                            .child(
                                CopyButton::new(code.user_code.clone())
                                    .show_label(true)
                                    .label(i18n::tr("github.copy_code"))
                                    .variant(ButtonVariant::Neutral)
                                    .bind(&self.code_copy_btn, move |s: &mut S| {
                                        &mut access(s).code_copy_btn
                                    })
                                    .build(&kit),
                            )
                            .child(
                                Button::new(i18n::tr("github.open_github"))
                                    .variant(ButtonVariant::Submit)
                                    .on_press(move |s: &mut S, tx: &mut Tx| {
                                        open_https_or_notice(access(s), &uri, tx);
                                    })
                                    .build(&kit),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(Spinner::new().size(14.0).build(&kit))
                            .child(
                                text(i18n::tr("github.waiting"))
                                    .font(theme.detail)
                                    .color(theme.muted),
                            ),
                    )
                    .child(
                        text(i18n::tr_fmt!("github.expires_in", time => &countdown))
                            .font(theme.detail)
                            .color(theme.muted),
                    );
                if memory_only {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::tr("github.not_persistent"))
                            .build(&kit),
                    );
                }
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("github.cancel"))
                        .on_press(move |s: &mut S| access(s).cancel_sign_in())
                        .build(&kit),
                );
                (body, footer)
            }
            SignInDialogPhase::Failed(error) => {
                let mut body = col().gap(10.0).child(
                    Callout::danger()
                        .role("alert")
                        .description(crate::text_bounds::soft_break_unbreakable(
                            &explain_account_error(error),
                        ))
                        .build(&kit),
                );
                if memory_only {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::tr("github.not_persistent"))
                            .build(&kit),
                    );
                }
                let continuation = dialog.continuation.clone();
                let footer = row()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("github.close"))
                            .on_press(move |s: &mut S| access(s).cancel_sign_in())
                            .build(&kit),
                    )
                    .child(
                        Button::new(i18n::tr("github.retry"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| {
                                access(s).start_sign_in(continuation.clone())
                            })
                            .build(&kit),
                    );
                (body, footer)
            }
        };

        crate::ui_kit::mount_dialog(
            SIGN_IN_DIALOG_KEY,
            &i18n::tr("github.sign_in"),
            None,
            440.0,
            None,
            body,
            footer,
            move |s: &mut S| access(s).cancel_sign_in(),
            &kit,
            overlays,
        );
    }
}

fn open_https_or_notice(state: &mut GitHubHostState, url: &str, tx: &mut Tx) {
    if is_https_link(url) {
        let _ = tx.open_url(url);
    } else {
        state.notices.push(GitHubNotice {
            kind: GitHubNoticeKind::Error,
            message: i18n::tr("github.link_refused"),
            action: None,
        });
    }
}

/// Opens a page stored on this computer. `Tx::open_url` refuses `file:` links.
pub(super) fn open_preview(state: &mut GitHubHostState, page: &std::path::Path, tx: &mut Tx) {
    if let Err(error) = tx.open_path(page) {
        state.notices.push(GitHubNotice {
            kind: GitHubNoticeKind::Error,
            message: error.to_string(),
            action: None,
        });
    }
}

pub(super) fn open_site_or_notice(state: &mut GitHubHostState, url: &str, tx: &mut Tx) {
    if is_site_link(url) {
        let _ = tx.open_url(url);
    } else {
        state.notices.push(GitHubNotice {
            kind: GitHubNoticeKind::Error,
            message: i18n::tr("github.link_refused"),
            action: None,
        });
    }
}
