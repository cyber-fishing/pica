//! The Git section's row: the command behind every push Pica makes (#222).

use gpui::{AnyElement, Context, IntoElement};
use pica_settings::{GitSettings, PushCommand};

use super::{SettingsPanel, choice_row};
use crate::components::SegmentedControl;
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
        ]
        .into_iter()
        .any(|key| i18n::tr(key).to_lowercase().contains(query))
    }

    pub(super) fn git_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let changed = cx.weak_entity();
        let selected = COMMANDS
            .iter()
            .position(|command| *command == self.draft.git.push_command)
            .unwrap_or(0);
        choice_row(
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
        )
    }
}
