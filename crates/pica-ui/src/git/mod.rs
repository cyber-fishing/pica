//! The Git panel: status, diff, stage, commit, fast-forward pull and a
//! confirmed push for the repository around the workspace folder
//! (docs/adr/0007-workspace-git.zh-CN.md).
//!
//! All Git work is `pica-git` running the system `git` on the background
//! executor; this module only shows its results. Saving documents before a
//! commit or pull, and reloading them after a pull, belong to the workbench
//! (`shell::git_host`), which reuses the normal save and external-change
//! paths.

mod diff;
mod panel;
mod render;
mod view_model;

use gpui::App;
use pica_git::PushCommand;

pub use diff::DiffView;
pub use panel::{GitAction, GitEvent, GitPanel};
pub(crate) use view_model::describe;
pub use view_model::{FileRow, Section};

/// The command Pica pushes with, as the saved Git settings say (#222): `git
/// push` until the user picks `git send-pack`. Whatever runs a push asks for
/// it when that work starts, so a saved change applies at once, in every
/// window, and without a restart. Only saved settings count; a draft in the
/// settings page changes nothing until it is saved.
pub(crate) fn push_command(cx: &App) -> PushCommand {
    crate::settings::SettingsManager::global(cx).map_or(PushCommand::Push, |manager| match manager
        .read(cx)
        .settings()
        .git
        .push_command
    {
        pica_settings::PushCommand::Push => PushCommand::Push,
        pica_settings::PushCommand::SendPack => PushCommand::SendPack,
    })
}

pub(crate) const PLUGIN: crate::official_plugins::OfficialPlugin =
    crate::official_plugins::OfficialPlugin {
        id: "git",
        title_key: "settings.plugin_git",
        description_key: "settings.plugin_git_description",
        category: crate::official_plugins::PluginCategory::Connections,
        use_hint_key: "settings.plugin_git_use",
        contributions: &[
            crate::official_plugins::Contribution::Panel(crate::sidebar::SidebarPanel::Git),
            crate::official_plugins::Contribution::WorkbenchActivation(
                |view, enabled, window, cx| {
                    if !enabled && let Some(panel) = view.git() {
                        panel.update(cx, |panel, cx| panel.deactivate(cx));
                    }
                    view.fallback_sidebar([crate::sidebar::SidebarPanel::Git], window, cx);
                },
            ),
        ],
    };
