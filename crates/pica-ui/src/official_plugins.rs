//! Static composition of the official plugins bundled with the desktop.

use gpui::{AnyElement, App, Context, Div, Global, MenuItem, Window};
use pica_settings::{PluginSettings, SettingsChange};

use crate::action_registry::{self, ActionDescriptor};
use crate::editor::EditorView;
use crate::fence::FenceRenderer;
use crate::settings::SettingsPanel;
use crate::shell::WorkbenchView;
use crate::sidebar::SidebarPanel;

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
    MenuCommand(MenuLocation, ActionDescriptor),
    AppActions(fn(&mut App)),
    EditorActions(fn(Div, &mut Context<EditorView>) -> Div),
    WorkbenchActions(fn(Div, &mut Context<WorkbenchView>) -> Div),
    WorkbenchActivation(fn(&mut WorkbenchView, bool, &mut Window, &mut Context<WorkbenchView>)),
    Fence(&'static FenceRenderer),
    FormulaRenderer(crate::math::FormulaRenderer),
    Panel(SidebarPanel),
    Settings {
        search_keys: &'static [&'static str],
        render: fn(&SettingsPanel, &mut Context<SettingsPanel>) -> AnyElement,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuLocation {
    File,
    Edit,
}

impl Contribution {
    pub(crate) fn command(self) -> Option<ActionDescriptor> {
        match self {
            Self::Command(action) | Self::MenuCommand(_, action) => Some(action),
            _ => None,
        }
    }
}

/// The primary group under which users can find a bundled plugin.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PluginCategory {
    Writing,
    Browse,
    Publishing,
    Connections,
    Agents,
}

impl PluginCategory {
    pub(crate) const ALL: [Self; 5] = [
        Self::Writing,
        Self::Browse,
        Self::Publishing,
        Self::Connections,
        Self::Agents,
    ];

    pub(crate) fn title_key(self) -> &'static str {
        match self {
            Self::Writing => "settings.plugins_category_writing",
            Self::Browse => "settings.plugins_category_browse",
            Self::Publishing => "settings.plugins_category_publishing",
            Self::Connections => "settings.plugins_category_connections",
            Self::Agents => "settings.plugins_category_agents",
        }
    }
}

pub(crate) struct OfficialPlugin {
    pub id: &'static str,
    pub title_key: &'static str,
    pub description_key: &'static str,
    pub category: PluginCategory,
    pub use_hint_key: &'static str,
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
    crate::pdf::PLUGIN,
    crate::shell::export_host::PLUGIN,
    crate::shell::site_publish::PLUGIN,
    crate::math::PLUGIN,
    crate::resource::PLUGIN,
    crate::editor::TABLE_PLUGIN,
    crate::sidebar::CHECKS_PLUGIN,
    crate::media::PLUGIN,
    crate::git::PLUGIN,
    crate::github::PLUGIN,
    crate::shell::desktop_plugins::LIVE_MCP,
    crate::shell::desktop_plugins::AGENT_REVIEW,
    crate::shell::desktop_plugins::WORKSPACE_TOOLS,
];

fn active_contributions(settings: &PluginSettings) -> impl Iterator<Item = Contribution> {
    PLUGINS
        .iter()
        .filter(|plugin| settings.enabled(plugin.id))
        .flat_map(|plugin| plugin.contributions.iter().copied())
}

pub(crate) fn formula_renderer(cx: &App) -> Option<crate::math::FormulaRenderer> {
    active_contributions(ActivePlugins::current(cx)).find_map(|item| match item {
        Contribution::FormulaRenderer(render) => Some(render),
        _ => None,
    })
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

pub(crate) fn panel_available(panel: SidebarPanel, cx: &App) -> bool {
    PLUGINS
        .iter()
        .find(|plugin| {
            plugin
                .contributions
                .iter()
                .any(|item| matches!(item, Contribution::Panel(owned) if *owned == panel))
        })
        .is_none_or(|plugin| plugin.enabled(cx))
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

pub(crate) fn menu_items(
    settings: &PluginSettings,
    location: MenuLocation,
) -> impl Iterator<Item = MenuItem> + '_ {
    active_contributions(settings).filter_map(move |item| match item {
        Contribution::MenuCommand(menu, action) if menu == location => {
            action_registry::registry().menu_item(action.id())
        }
        _ => None,
    })
}

/// App actions are registered once. Their handlers check the active plugin
/// state so they can be enabled and disabled without restarting the app.
pub(crate) fn install_app_actions(cx: &mut App) {
    for item in PLUGINS.iter().flat_map(|plugin| plugin.contributions) {
        if let Contribution::AppActions(install) = item {
            install(cx);
        }
    }
}

pub(crate) fn workbench_activation_changed(
    view: &mut WorkbenchView,
    change: &SettingsChange,
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
) {
    for plugin in PLUGINS {
        let enabled = change.current.plugins.enabled(plugin.id);
        if enabled == change.previous.plugins.enabled(plugin.id) {
            continue;
        }
        for item in plugin.contributions {
            if let Contribution::WorkbenchActivation(apply) = item {
                apply(view, enabled, window, cx);
            }
        }
    }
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
        let mut panels = HashSet::new();
        for plugin in PLUGINS {
            assert!(
                !plugin.id.is_empty() && ids.insert(plugin.id),
                "{}",
                plugin.id
            );
            for item in plugin.contributions {
                if let Contribution::Panel(panel) = item {
                    assert!(*panel != SidebarPanel::Files);
                    assert!(panels.insert(panel));
                }
                if let Contribution::Fence(renderer) = item {
                    assert!(!renderer.language.is_empty());
                    assert!(languages.insert(renderer.language.to_ascii_lowercase()));
                }
            }
        }
        assert!(action_registry::registry().validate().is_ok());
    }
}
