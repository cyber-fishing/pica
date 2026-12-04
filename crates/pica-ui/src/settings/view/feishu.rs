use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use pica_lark::{AccountId, CancelToken, FeishuMarkdownCli, LarkEnv, LarkError, LarkTransport};
use pica_settings::SettingsSectionModel as _;

use super::{SettingsPanel, choice_row};
use crate::components::{Button, ButtonKind};
use crate::{Theme, i18n};

#[derive(Default)]
pub(super) struct Probe {
    pending: Option<CancelToken>,
    result: Option<Result<Connection, LarkError>>,
}

struct Connection {
    version: String,
    account: AccountId,
}

impl Probe {
    pub(super) fn reset(&mut self) {
        if let Some(cancel) = self.pending.take() {
            cancel.cancel();
        }
        self.result = None;
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.reset();
    }
}

fn check(path: &str, cancel: &CancelToken) -> Result<Connection, LarkError> {
    let mut cli = if path.is_empty() {
        FeishuMarkdownCli::system()
    } else {
        FeishuMarkdownCli::new(path, LarkEnv::from_process())
    };
    let version = cli.check_version(cancel)?;
    let account = cli.current_account(cancel)?;
    Ok(Connection { version, account })
}

impl SettingsPanel {
    pub(super) fn sync_feishu_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.feishu_probe.reset();
        self.feishu_cli_path.update(cx, |field, cx| {
            field.set_value(self.draft.feishu.cli_path.clone(), window, cx);
        });
    }

    fn check_feishu(&mut self, cx: &mut Context<Self>) {
        if !self.draft.plugins.enabled(crate::shell::feishu::PLUGIN.id) {
            return;
        }
        self.feishu_probe.reset();
        let path = self.draft.feishu.cli_path.clone();
        let cancel = CancelToken::new();
        self.feishu_probe.pending = Some(cancel.clone());
        cx.spawn(async move |this, cx| {
            let worker_cancel = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move { check(&path, &worker_cancel) })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.feishu_probe.pending = None;
                this.feishu_probe.result = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn feishu_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let path = choice_row(
            "feishu-cli",
            i18n::tr("settings.feishu_cli_path"),
            i18n::tr("settings.feishu_cli_path_description"),
            self.feishu_cli_path.clone().into_any_element(),
            &theme,
            cx.listener(|this, _, window, cx| {
                this.draft.feishu.cli_path.clear();
                this.sync_feishu_path(window, cx);
                this.clear_resolved_conflicts();
                this.error = None;
                this.status = None;
                cx.notify();
            }),
        );
        let checking = self.feishu_probe.pending.is_some();
        let button = if checking {
            Button::new("settings-feishu-cancel")
                .label(i18n::tr("settings.feishu_cancel"))
                .kind(ButtonKind::Secondary)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.feishu_probe.reset();
                    cx.notify();
                }))
        } else {
            Button::new("settings-feishu-check")
                .label(i18n::tr("settings.feishu_check"))
                .kind(ButtonKind::Secondary)
                .disabled(self.draft.feishu.validate().is_err())
                .on_click(cx.listener(|this, _, _, cx| this.check_feishu(cx)))
        };
        let status = if checking {
            i18n::tr("settings.feishu_checking")
        } else {
            match self.feishu_probe.result.as_ref() {
                Some(Ok(connection)) => i18n::text(
                    "settings.feishu_verified",
                    &[
                        ("version".to_owned(), connection.version.clone()),
                        ("account".to_owned(), connection.account.as_str().to_owned()),
                    ],
                    "Feishu CLI account verified",
                ),
                Some(Err(error)) => i18n::tr(error_message(error)),
                None => i18n::tr("settings.feishu_manual_check"),
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(theme.shell.gap))
            .child(path)
            .child(div().child(button))
            .child(
                div()
                    .id("settings-feishu-status")
                    .role(gpui::Role::Status)
                    .text_size(px(theme.shell.ui_font_size_small))
                    .text_color(theme.shell.text_muted)
                    .child(status),
            )
            .into_any_element()
    }
}

fn error_message(error: &LarkError) -> &'static str {
    match error {
        LarkError::CliNotFound => "settings.feishu_missing",
        LarkError::CliTooOld { .. } => "settings.feishu_old",
        LarkError::AuthenticationRequired => "settings.feishu_sign_in",
        LarkError::AccountUnavailable => "settings.feishu_unverified",
        LarkError::PermissionDenied => "settings.feishu_permission",
        LarkError::Timeout(_) => "settings.feishu_timeout",
        _ => "settings.feishu_failed",
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn an_explicit_settings_check_verifies_the_selected_cli_and_user(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("test directory");
        let cli = folder.path().join("feishu test cli");
        std::fs::write(
            &cli,
            r#"#!/bin/sh
case "$*" in
  --version) printf '%s\n' 'lark-cli 1.0.100';;
  'auth status --json --verify')
    printf '%s\n' '{"brand":"feishu","appId":"cli_test","identity":"user","verified":true,"identities":{"user":{"available":true,"verified":true,"openId":"ou_test"}}}'
    ;;
  *) exit 2;;
esac
"#,
        )
        .expect("fake CLI");
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).expect("executable");
        cx.update(|cx| {
            Theme::light().install(cx);
            crate::components::init(cx);
        });
        let (panel, visual) = cx.add_window_view(|window, cx| {
            let manager = crate::settings::SettingsManager::ensure(cx);
            SettingsPanel::new(manager, window, cx)
        });
        panel.update_in(visual, |panel, window, cx| {
            panel.select_section(super::super::SettingsSection::Plugins, cx);
            panel.draft.plugins.set_enabled("feishu", true);
            panel.feishu_cli_path.update(cx, |field, cx| {
                field.set_text(cli.to_string_lossy().into_owned(), window, cx);
            });
        });
        visual.run_until_parked();
        assert!(panel.read_with(visual, |panel, _| {
            panel.feishu_probe.pending.is_none() && panel.feishu_probe.result.is_none()
        }));
        panel.update(visual, |panel, cx| panel.check_feishu(cx));
        visual.run_until_parked();
        panel.read_with(visual, |panel, _| {
            let result = panel
                .feishu_probe
                .result
                .as_ref()
                .expect("check result")
                .as_ref()
                .expect("verified CLI");
            assert_eq!(result.version, "1.0.100");
            assert_eq!(result.account.as_str(), "feishu:cli_test:ou_test");
        });
    }
}
