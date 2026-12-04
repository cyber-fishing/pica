//! The bundled desktop document-export plugin and its entry points.

use gpui::{App, Context, Window};

use crate::action_registry::{
    ActionDescriptor, ActionFactory, DefaultBinding, DocumentKind, EXPORT_DOCUMENT_ID,
    RevisionPolicy, TargetRequirement, UnavailablePolicy,
};
use crate::components::Icon;
use crate::keymap::ExportDocument;
use crate::official_plugins::{Contribution, MenuLocation, OfficialPlugin};
use crate::shell::{WorkbenchView, app_actions::workbench_command};

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "document_export",
    title_key: "settings.plugin_document_export",
    description_key: "settings.plugin_document_export_description",
    category: crate::official_plugins::PluginCategory::Publishing,
    use_hint_key: "settings.plugin_document_export_use",
    contributions: &[
        Contribution::MenuCommand(MenuLocation::File, EXPORT_DOCUMENT),
        Contribution::AppActions(install_actions),
        Contribution::WorkbenchActivation(workbench_activation),
    ],
};

fn install_actions(cx: &mut App) {
    workbench_command::<ExportDocument>(cx, WorkbenchView::show_export);
}

fn workbench_activation(
    view: &mut WorkbenchView,
    enabled: bool,
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
) {
    if !enabled {
        view.deactivate_export(window, cx);
    }
}

const EXPORT_DOCUMENT: ActionDescriptor = ActionDescriptor {
    id: EXPORT_DOCUMENT_ID,
    title_key: "menu.export",
    accessibility_key: "shell.export_current",
    icon: Icon::Export,
    default_binding: Some(DefaultBinding {
        mac: "cmd-shift-e",
        other: "ctrl-shift-e",
        context: None,
    }),
    target: TargetRequirement {
        document: DocumentKind::Markdown,
        revision: RevisionPolicy::BackgroundStart,
    },
    unavailable: UnavailablePolicy::Explain,
    unavailable_key: None,
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ExportDocument>(),
};
