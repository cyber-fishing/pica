//! Settings controls for the committed Live identity registry.

use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, px,
};
use pica_settings::{AgentRole, McpWriteMode};

use super::{SettingsPanel, choice_row};
use crate::components::{Button, Switch};
use crate::{i18n, theme::Theme};

fn role_label(role: AgentRole) -> SharedString {
    i18n::tr(match role {
        AgentRole::Author => "settings.mcp_author",
        AgentRole::Reviewer => "settings.mcp_reviewer",
    })
}

impl SettingsPanel {
    /// Changes the draft approval policy. Save commits it for all Live clients.
    pub fn set_mcp_agent_review(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.draft.mcp.allow_agent_review = enabled;
        self.clear_resolved_conflicts();
        self.error = None;
        self.status = None;
        cx.notify();
    }

    fn issue_mcp_credential(
        &mut self,
        principal: Option<&str>,
        role: AgentRole,
        cx: &mut Context<Self>,
    ) {
        let mut registry = self.manager.read(cx).settings().mcp.credentials.clone();
        let token = match registry.issue(principal, role) {
            Ok(token) => token,
            Err(error) => {
                self.error = Some(error.to_string().into());
                self.status = None;
                cx.notify();
                return;
            }
        };
        match self
            .manager
            .update(cx, |manager, cx| manager.save_mcp_credentials(registry, cx))
        {
            Ok(()) => {
                cx.write_to_clipboard(ClipboardItem::new_string(token));
                self.status = Some(i18n::tr("settings.mcp_credential_copied"));
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error.to_string().into());
                self.status = None;
            }
        }
        cx.notify();
    }

    fn revoke_mcp_credential(&mut self, principal: &str, cx: &mut Context<Self>) {
        let mut registry = self.manager.read(cx).settings().mcp.credentials.clone();
        registry.revoke(principal);
        match self
            .manager
            .update(cx, |manager, cx| manager.save_mcp_credentials(registry, cx))
        {
            Ok(()) => {
                self.status = Some(i18n::tr("settings.mcp_credential_revoked"));
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error.to_string().into());
                self.status = None;
            }
        }
        cx.notify();
    }

    pub(super) fn mcp_credentials_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let review_changed = cx.weak_entity();
        let approval = (self
            .draft
            .plugins
            .enabled(crate::shell::desktop_plugins::LIVE_MCP.id)
            && self.draft.mcp.write_mode == McpWriteMode::ReviewRequired)
            .then(|| {
                choice_row(
                    "mcp-agent-review",
                    i18n::tr("settings.mcp_agent_review"),
                    i18n::tr("settings.mcp_agent_review_description"),
                    Switch::new("settings-mcp-agent-review")
                        .checked(self.draft.mcp.allow_agent_review)
                        .label(i18n::tr("settings.mcp_agent_review"))
                        .on_change(move |checked, _, cx| {
                            let _ = review_changed.update(cx, |panel, cx| {
                                panel.set_mcp_agent_review(checked, cx);
                            });
                        })
                        .into_any_element(),
                    &theme,
                    cx.listener(|this, _, _, cx| this.set_mcp_agent_review(false, cx)),
                )
            });
        let agents = self
            .manager
            .read(cx)
            .settings()
            .mcp
            .credentials
            .agents()
            .to_vec();
        let mut registry = div()
            .id("settings-mcp-credential-registry")
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .p(px(shell.space_md))
            .border_1()
            .border_color(shell.border)
            .rounded(px(theme.corner_radius))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(i18n::tr("settings.mcp_credentials")),
            )
            .child(
                div()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(i18n::tr("settings.mcp_credentials_description")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(shell.space_sm))
                    .child(
                        Button::new("settings-mcp-register-author")
                            .label(i18n::tr("settings.mcp_register_author"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.issue_mcp_credential(None, AgentRole::Author, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-mcp-register-reviewer")
                            .label(i18n::tr("settings.mcp_register_reviewer"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.issue_mcp_credential(None, AgentRole::Reviewer, cx);
                            })),
                    ),
            );
        for agent in agents {
            let principal = agent.principal().to_owned();
            let fingerprint = agent.fingerprint().to_owned();
            let current = agent.role();
            let next = match current {
                AgentRole::Author => AgentRole::Reviewer,
                AgentRole::Reviewer => AgentRole::Author,
            };
            let rotate_id = principal.clone();
            let change_id = principal.clone();
            registry =
                registry.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-mcp-credential-{fingerprint}"
                        )))
                        .flex()
                        .flex_col()
                        .gap(px(shell.space_sm))
                        .pt(px(shell.space_sm))
                        .border_t_1()
                        .border_color(shell.border)
                        .child(div().child(role_label(current)))
                        .child(
                            div()
                                .font(gpui::font(theme.mono_font.clone()))
                                .text_size(px(shell.ui_font_size_small))
                                .text_color(shell.text_muted)
                                .child(fingerprint.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(shell.space_sm))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "settings-mcp-rotate-{fingerprint}"
                                    )))
                                    .label(i18n::tr("settings.mcp_rotate_credential"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.issue_mcp_credential(Some(&rotate_id), current, cx);
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "settings-mcp-change-role-{fingerprint}"
                                    )))
                                    .label(i18n::tr(match next {
                                        AgentRole::Author => "settings.mcp_make_author",
                                        AgentRole::Reviewer => "settings.mcp_make_reviewer",
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.issue_mcp_credential(Some(&change_id), next, cx);
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "settings-mcp-revoke-{fingerprint}"
                                    )))
                                    .label(i18n::tr("settings.mcp_revoke_credential"))
                                    .danger()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.revoke_mcp_credential(&principal, cx);
                                    })),
                                ),
                        ),
                );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .children(approval)
            .child(registry)
            .into_any_element()
    }
}
