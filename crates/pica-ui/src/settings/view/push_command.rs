//! The Git section's row: the command behind every push Pica makes (#222).

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};
use pica_settings::{GitSettings, PushCommand};

use super::{SettingsPanel, SettingsPanelEvent, choice_row};
use crate::components::{Button, ButtonKind, SegmentedControl};
use crate::i18n;
use crate::theme::Theme;

/// The commands the page offers, in the order it lists them.
const COMMANDS: [PushCommand; 2] = [PushCommand::Push, PushCommand::SendPack];

fn command_label(command: PushCommand) -> gpui::SharedString {
    match command {
        PushCommand::Push => i18n::tr("settings.push_command_push"),
        PushCommand::SendPack => i18n::tr("settings.push_command_send_pack"),
    }
}

impl SettingsPanel {
    /// Selects the draft push command. Every push uses it once the draft is
    /// saved.
    pub fn set_push_command(&mut self, command: PushCommand, cx: &mut Context<Self>) {
        self.draft.git.push_command = command;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Whether the push command row matches the current settings filter.
    pub(super) fn push_command_matches(&self, query: &str) -> bool {
        [
            "settings.push_command",
            "settings.push_command_description",
            "settings.push_command_push",
            "settings.push_command_send_pack",
            "site_publish.workspace_record",
        ]
        .into_iter()
        .any(|key| i18n::tr(key).to_lowercase().contains(query))
    }

    pub(crate) fn refresh_publish_record(&mut self, cx: &mut Context<Self>) {
        if !crate::shell::site_publish::PLUGIN.enabled(cx) {
            self.published_site = None;
            cx.notify();
            return;
        }
        let Some(root) = self.mcp_workspace.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let read_root = root.clone();
            let record = cx
                .background_executor()
                .spawn(async move { crate::shell::site_publish::last_publication(&read_root) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if crate::shell::site_publish::PLUGIN.enabled(cx)
                    && this.mcp_workspace.as_ref() == Some(&root)
                {
                    this.published_site = record;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Forgets the shown publish target in the workspace's publish state, so
    /// that neither "Publish website…" nor the Publish panel fill it in again.
    fn clear_publish_record(&mut self, cx: &mut Context<Self>) {
        if !crate::shell::site_publish::PLUGIN.enabled(cx) {
            return;
        }
        let (Some(root), Some(shown)) = (self.mcp_workspace.clone(), self.published_site.clone())
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let clear_root = root.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    crate::shell::site_publish::forget_publication(&clear_root, &shown.id)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.mcp_workspace.as_ref() != Some(&root) {
                    return;
                }
                if result.is_ok() {
                    this.published_site = None;
                    cx.emit(SettingsPanelEvent::SitePublishRecordCleared);
                } else {
                    this.error = Some(i18n::tr("site_publish.clear_failed"));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn git_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let changed = cx.weak_entity();
        let selected = COMMANDS
            .iter()
            .position(|command| *command == self.draft.git.push_command)
            .unwrap_or(0);
        let push = choice_row(
            "push-command",
            i18n::tr("settings.push_command"),
            i18n::tr("settings.push_command_description"),
            COMMANDS
                .iter()
                .fold(
                    SegmentedControl::new("settings-push-command"),
                    |control, command| control.option(command_label(*command)),
                )
                .selected(selected)
                .on_change(move |index, _, cx| {
                    if let Some(command) = COMMANDS.get(index) {
                        let _ = changed.update(cx, |this, cx| this.set_push_command(*command, cx));
                    }
                })
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.set_push_command(GitSettings::default().push_command, cx);
            }),
        );
        let publication = (crate::shell::site_publish::PLUGIN.enabled(cx)
            && self.mcp_workspace.is_some())
        .then(|| {
            let mut group = div()
                .flex()
                .flex_col()
                .gap(px(theme.shell.gap))
                .child(i18n::tr("site_publish.workspace_record"));
            if let Some(record) = &self.published_site {
                group = group
                    .child(record.title.clone())
                    .children(record.url.iter().cloned())
                    .child(
                        div().child(
                            Button::new("settings-clear-site-publish-record")
                                .kind(ButtonKind::Ghost)
                                .label(i18n::tr("site_publish.clear_record"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.clear_publish_record(cx)),
                                ),
                        ),
                    );
            } else {
                group = group.child(i18n::tr("site_publish.no_record"));
            }
            group
        });
        div()
            .flex()
            .flex_col()
            .gap(px(theme.shell.space_md))
            .children(
                (self.draft.plugins.enabled(crate::git::PLUGIN.id)
                    || self
                        .draft
                        .plugins
                        .enabled(crate::shell::site_publish::PLUGIN.id))
                .then_some(push),
            )
            .children(publication)
            .into_any_element()
    }
}
