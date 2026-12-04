//! Static composition of the official plugins bundled with the desktop.

use gpui::{AnyElement, App, Context, Div, Global, MenuItem};
use pica_settings::PluginSettings;

use crate::action_registry::{self, ActionDescriptor};
use crate::editor::EditorView;
use crate::fence::FenceRenderer;
use crate::settings::SettingsPanel;
use crate::shell::WorkbenchView;

/// The committed activation state shared by settings, surfaces and views.
pub(crate) struct ActivePlugins(pub PluginSettings);

impl Global for ActivePlugins {}

impl ActivePlugins {
    pub(crate) fn current(cx: &App) -> &PluginSettings {
        static DEFAULT: PluginSettings = PluginSettings::new();
        cx.try_global::<Self>().map_or(&DEFAULT, |active| &active.0)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Contribution {
    Command(ActionDescriptor),
    EditMenuCommand(ActionDescriptor),
    EditorActions(fn(Div, &mut Context<EditorView>) -> Div),
    WorkbenchActions(fn(Div, &mut Context<WorkbenchView>) -> Div),
    Fence(&'static FenceRenderer),
    Settings {
        search_keys: &'static [&'static str],
        render: fn(&SettingsPanel, &mut Context<SettingsPanel>) -> AnyElement,
    },
}

impl Contribution {
    fn command(self) -> Option<ActionDescriptor> {
        match self {
            Self::Command(action) | Self::EditMenuCommand(action) => Some(action),
            _ => None,
        }
    }
}

pub(crate) struct OfficialPlugin {
    pub id: &'static str,
    pub title_key: &'static str,
    pub description_key: &'static str,
    pub contributions: &'static [Contribution],
}

impl OfficialPlugin {
    pub(crate) fn enabled(&self, cx: &App) -> bool {
        ActivePlugins::current(cx).enabled(self.id)
    }
}

pub(crate) const PLUGINS: &[OfficialPlugin] = &[
    crate::editor::formatter::PLUGIN,
    #[cfg(feature = "syntax-highlighting")]
    crate::highlight::PLUGIN,
    crate::mermaid::PLUGIN,
    crate::shell::feishu::PLUGIN,
];

fn active_contributions(settings: &PluginSettings) -> impl Iterator<Item = Contribution> {
    PLUGINS
        .iter()
        .filter(|plugin| settings.enabled(plugin.id))
        .flat_map(|plugin| plugin.contributions.iter().copied())
}

/// All installed commands are known to the shortcut preferences even while
/// their owner is disabled.
pub(crate) fn commands() -> impl Iterator<Item = ActionDescriptor> {
    PLUGINS.iter().flat_map(|plugin| {
        plugin
            .contributions
            .iter()
            .filter_map(|item| item.command())
    })
}

pub(crate) fn action_available(id: &str, cx: &App) -> bool {
    PLUGINS
        .iter()
        .find(|plugin| {
            plugin
                .contributions
                .iter()
                .any(|item| item.command().is_some_and(|command| command.id() == id))
        })
        .is_none_or(|plugin| plugin.enabled(cx))
}

pub(crate) fn edit_menu_items(settings: &PluginSettings) -> impl Iterator<Item = MenuItem> {
    active_contributions(settings).filter_map(|item| match item {
        Contribution::EditMenuCommand(action) => action_registry::registry().menu_item(action.id()),
        _ => None,
    })
}

pub(crate) fn editor_actions(mut root: Div, cx: &mut Context<EditorView>) -> Div {
    for plugin in PLUGINS {
        if !plugin.enabled(cx) {
            continue;
        }
        for item in plugin.contributions {
            if let Contribution::EditorActions(attach) = item {
                root = attach(root, cx);
            }
        }
    }
    root
}

pub(crate) fn workbench_actions(mut root: Div, cx: &mut Context<WorkbenchView>) -> Div {
    for plugin in PLUGINS {
        if !plugin.enabled(cx) {
            continue;
        }
        for item in plugin.contributions {
            if let Contribution::WorkbenchActions(attach) = item {
                root = attach(root, cx);
            }
        }
    }
    root
}

pub(crate) fn fence_renderers(cx: &App) -> impl Iterator<Item = &'static FenceRenderer> + '_ {
    active_contributions(ActivePlugins::current(cx)).filter_map(|item| match item {
        Contribution::Fence(renderer) => Some(renderer),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn installed_plugins_declare_unique_ids_commands_and_languages() {
        let mut ids = HashSet::new();
        let mut languages = HashSet::new();
        for plugin in PLUGINS {
            assert!(
                !plugin.id.is_empty() && ids.insert(plugin.id),
                "{}",
                plugin.id
            );
            for item in plugin.contributions {
                if let Contribution::Fence(renderer) = item {
                    assert!(!renderer.language.is_empty());
                    assert!(languages.insert(renderer.language.to_ascii_lowercase()));
                }
            }
        }
        assert!(action_registry::registry().validate().is_ok());
    }
}
