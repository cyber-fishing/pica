//! Optional desktop tools that share the workbench's documents and tasks.

use gpui::{Context, Div, InteractiveElement, Window};

use super::{PaneTab, WorkbenchView};
use crate::action_registry::{
    ANY_TARGET, ActionDescriptor, ActionFactory, DefaultBinding, TOGGLE_DRAFT, UnavailablePolicy,
};
use crate::components::Icon;
use crate::editor::ToggleDraft;
use crate::keymap::SearchInWorkspace;
use crate::official_plugins::{Contribution, MenuLocation, OfficialPlugin};
use crate::sidebar::SidebarPanel;

pub(crate) const WORKSPACE_TOOLS: OfficialPlugin = OfficialPlugin {
    id: "workspace_tools",
    title_key: "settings.plugin_workspace_tools",
    description_key: "settings.plugin_workspace_tools_description",
    category: crate::official_plugins::PluginCategory::Browse,
    use_hint_key: "settings.plugin_workspace_tools_use",
    contributions: &[
        Contribution::MenuCommand(
            MenuLocation::Edit,
            ActionDescriptor {
                id: "workspace.search",
                title_key: "menu.search_workspace",
                accessibility_key: "menu.search_workspace",
                icon: Icon::Search,
                default_binding: Some(DefaultBinding {
                    mac: "cmd-shift-f",
                    other: "ctrl-shift-f",
                    context: None,
                }),
                target: ANY_TARGET,
                unavailable: UnavailablePolicy::Disable,
                unavailable_key: None,
                menu: true,
                command_palette: true,
                rebindable: false,
                action: ActionFactory::of::<SearchInWorkspace>(),
            },
        ),
        Contribution::Command(TOGGLE_DRAFT),
        Contribution::Panel(SidebarPanel::Outline),
        Contribution::Panel(SidebarPanel::Search),
        Contribution::WorkbenchActions(workspace_actions),
        Contribution::WorkbenchActivation(|view, enabled, window, cx| {
            if !enabled && let Some(open) = &view.open {
                open.search.update(cx, |search, cx| search.deactivate(cx));
            }
            view.fallback_sidebar([SidebarPanel::Search, SidebarPanel::Outline], window, cx);
        }),
    ],
};

pub(crate) const AGENT_REVIEW: OfficialPlugin = OfficialPlugin {
    id: "agent_review",
    title_key: "settings.plugin_agent_review",
    description_key: "settings.plugin_agent_review_description",
    category: crate::official_plugins::PluginCategory::Agents,
    use_hint_key: "settings.plugin_agent_review_use",
    contributions: &[
        Contribution::Panel(SidebarPanel::Review),
        Contribution::WorkbenchActivation(|view, enabled, window, cx| {
            if !enabled {
                view.retire_plugin_tasks("agent_review", cx);
                view.take_review_origin(cx);
                view.close_workspace_page(PaneTab::Review, window, cx);
            }
        }),
    ],
};

pub(crate) const LIVE_MCP: OfficialPlugin = OfficialPlugin {
    id: "live_mcp",
    title_key: "settings.plugin_live_mcp",
    description_key: "settings.plugin_live_mcp_description",
    category: crate::official_plugins::PluginCategory::Agents,
    use_hint_key: "settings.plugin_live_mcp_use",
    contributions: &[
        Contribution::Settings {
            search_keys: crate::settings::SettingsPanel::MCP_SEARCH_KEYS,
            render: crate::settings::SettingsPanel::mcp_section,
        },
        Contribution::WorkbenchActivation(|view, enabled, _, cx| {
            if !enabled {
                view.retire_plugin_tasks("live_mcp", cx);
                if let Some(model) = view.model() {
                    model.update(cx, |model, cx| model.end_all_live_sessions(cx));
                }
            }
        }),
    ],
};

fn workspace_actions(root: Div, cx: &mut Context<WorkbenchView>) -> Div {
    root.on_action(cx.listener(|view, _: &SearchInWorkspace, window, cx| {
        view.show_panel(SidebarPanel::Search, window, cx);
    }))
    .on_action(cx.listener(|view, _: &ToggleDraft, _, cx| view.toggle_active_draft(cx)))
}

impl WorkbenchView {
    pub(crate) fn fallback_sidebar(
        &mut self,
        panels: impl IntoIterator<Item = SidebarPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = &mut self.open
            && panels
                .into_iter()
                .any(|panel| open.panel == panel && !panel.available(cx))
        {
            open.panel = SidebarPanel::Files;
            if !self.layout.sidebar_collapsed {
                self.retarget(window, cx);
            }
        }
        self.sync_panel_visibility(cx);
        cx.notify();
    }

    pub(crate) fn retire_plugin_tasks(&self, id: &'static str, cx: &mut Context<Self>) {
        if let Some(tasks) = self.model().and_then(|model| model.read(cx).task_center()) {
            tasks.update(cx, |tasks, cx| tasks.retire_plugin(id, cx));
        }
    }
}
