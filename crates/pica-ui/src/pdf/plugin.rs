//! Optional workbench integration for the desktop PDF reader.

use gpui::{App, Context, Div, InteractiveElement as _, Window};

use crate::action_registry::{
    ActionDescriptor, ActionFactory, DefaultBinding, MARKDOWN_TARGET, UnavailablePolicy,
};
use crate::components::Icon;
use crate::keymap::InsertPdfPageLink;
use crate::official_plugins::{Contribution, MenuLocation, OfficialPlugin};
use crate::shell::{ShellError, WorkbenchView};

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "pdf_reader",
    title_key: "settings.plugin_pdf_reader",
    description_key: "settings.plugin_pdf_reader_description",
    category: crate::official_plugins::PluginCategory::Browse,
    use_hint_key: "settings.plugin_pdf_reader_use",
    contributions: &[
        Contribution::MenuCommand(MenuLocation::Edit, INSERT_PDF_PAGE_LINK),
        Contribution::WorkbenchActions(actions),
        Contribution::WorkbenchActivation(activation_changed),
    ],
};

const INSERT_PDF_PAGE_LINK: ActionDescriptor = ActionDescriptor {
    id: "editor.insert_pdf_page_link",
    title_key: "menu.insert_pdf_page_link",
    accessibility_key: "menu.insert_pdf_page_link",
    icon: Icon::File,
    default_binding: Some(DefaultBinding {
        mac: "cmd-alt-l",
        other: "ctrl-alt-l",
        context: None,
    }),
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: true,
    command_palette: false,
    rebindable: false,
    action: ActionFactory::of::<InsertPdfPageLink>(),
};

pub(crate) fn require_reader(cx: &App) -> Result<(), ShellError> {
    if PLUGIN.enabled(cx) {
        Ok(())
    } else {
        Err(ShellError::PluginDisabled(crate::i18n::tr(
            "settings.plugin_enable_pdf_reader",
        )))
    }
}

fn actions(root: Div, cx: &mut Context<WorkbenchView>) -> Div {
    root.on_action(cx.listener(|view, _: &InsertPdfPageLink, _, cx| {
        view.insert_pdf_page_link(cx);
    }))
}

fn activation_changed(
    view: &mut WorkbenchView,
    enabled: bool,
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
) {
    if !enabled {
        view.close_pdf_tabs(window, cx);
    }
}
