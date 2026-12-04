//! The bundled Markdown formatter and its editor command.

use gpui::{Context, Div, InteractiveElement};

use super::{EditorView, FormatDocument};
use crate::action_registry::{
    ActionDescriptor, ActionFactory, DefaultBinding, FORMAT_DOCUMENT_ID, MARKDOWN_TARGET,
    UnavailablePolicy,
};
use crate::components::Icon;
use crate::official_plugins::{Contribution, MenuLocation, OfficialPlugin};

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "formatter",
    title_key: "settings.plugin_formatter",
    description_key: "settings.plugin_formatter_description",
    category: crate::official_plugins::PluginCategory::Writing,
    use_hint_key: "settings.plugin_formatter_use",
    contributions: &[
        Contribution::MenuCommand(MenuLocation::Edit, FORMAT_DOCUMENT),
        Contribution::EditorActions(attach),
    ],
};

fn attach(root: Div, cx: &mut Context<EditorView>) -> Div {
    root.on_action(cx.listener(|view, _: &FormatDocument, _, cx| {
        view.format_document_changed(cx);
    }))
}

impl EditorView {
    /// Formats through the editor's transaction and undo pipeline.
    pub(crate) fn format_document_changed(&mut self, cx: &mut Context<Self>) -> bool {
        PLUGIN.enabled(cx)
            && self.is_markdown(cx)
            && self.run(&pica_editor::format::format_document, cx)
    }
}

const FORMAT_DOCUMENT: ActionDescriptor = ActionDescriptor {
    id: FORMAT_DOCUMENT_ID,
    title_key: "menu.format_document",
    accessibility_key: "menu.format_document",
    icon: Icon::FileText,
    default_binding: Some(DefaultBinding {
        mac: "shift-alt-f",
        other: "shift-alt-f",
        context: Some(crate::editor::KEY_CONTEXT),
    }),
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<FormatDocument>(),
};
