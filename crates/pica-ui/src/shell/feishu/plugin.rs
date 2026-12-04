//! Feishu's contributions to the desktop action and workbench registries.

use super::{
    CreateFeishuDocument, ImportFromFeishu, LinkToFeishu, ShowFeishuDiff, SyncWithFeishu,
    UnlinkFromFeishu,
};
use crate::action_registry::{
    ANY_TARGET, ActionDescriptor, ActionFactory, FEISHU_CREATE_ID, FEISHU_DIFF_ID,
    FEISHU_IMPORT_ID, FEISHU_LINK_ID, FEISHU_SYNC_ID, FEISHU_UNLINK_ID, MARKDOWN_TARGET,
    UnavailablePolicy,
};
use crate::components::Icon;
use crate::official_plugins::{Contribution, OfficialPlugin};
use crate::settings::SettingsPanel;

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "feishu",
    title_key: "settings.plugin_feishu",
    description_key: "settings.plugin_feishu_description",
    category: crate::official_plugins::PluginCategory::Connections,
    use_hint_key: "settings.plugin_feishu_use",
    contributions: &[
        Contribution::Command(FEISHU_IMPORT),
        Contribution::Command(FEISHU_SYNC),
        Contribution::Command(FEISHU_UNLINK),
        Contribution::Command(FEISHU_LINK),
        Contribution::Command(FEISHU_DIFF),
        Contribution::Command(FEISHU_CREATE),
        Contribution::WorkbenchActions(super::contribute_actions),
        Contribution::WorkbenchActivation(|view, _, _, cx| view.attach_feishu_status(cx)),
        Contribution::Settings {
            search_keys: &["settings.feishu_cli_path", "settings.feishu_check"],
            render: SettingsPanel::feishu_section,
        },
    ],
};

const FEISHU_IMPORT: ActionDescriptor = ActionDescriptor {
    id: FEISHU_IMPORT_ID,
    title_key: "feishu_sync.import_title",
    accessibility_key: "feishu_sync.import_title",
    icon: Icon::FilePlus,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ImportFromFeishu>(),
};

const FEISHU_SYNC: ActionDescriptor = ActionDescriptor {
    id: FEISHU_SYNC_ID,
    title_key: "feishu_sync.sync_title",
    accessibility_key: "feishu_sync.sync_title",
    icon: Icon::ExternalLink,
    default_binding: None,
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<SyncWithFeishu>(),
};

const FEISHU_UNLINK: ActionDescriptor = ActionDescriptor {
    id: FEISHU_UNLINK_ID,
    title_key: "feishu_sync.unlink_title",
    accessibility_key: "feishu_sync.unlink_title",
    icon: Icon::ExternalLink,
    default_binding: None,
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<UnlinkFromFeishu>(),
};

const fn feishu_note_command(
    id: &'static str,
    title_key: &'static str,
    action: ActionFactory,
) -> ActionDescriptor {
    ActionDescriptor {
        id,
        title_key,
        accessibility_key: title_key,
        icon: Icon::ExternalLink,
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: Some("command_palette.unavailable_markdown"),
        menu: false,
        command_palette: true,
        rebindable: true,
        action,
    }
}

const FEISHU_LINK: ActionDescriptor = feishu_note_command(
    FEISHU_LINK_ID,
    "feishu_sync.link_title",
    ActionFactory::of::<LinkToFeishu>(),
);

const FEISHU_DIFF: ActionDescriptor = feishu_note_command(
    FEISHU_DIFF_ID,
    "feishu_sync.diff_title",
    ActionFactory::of::<ShowFeishuDiff>(),
);

const FEISHU_CREATE: ActionDescriptor = feishu_note_command(
    FEISHU_CREATE_ID,
    "feishu_sync.create_title",
    ActionFactory::of::<CreateFeishuDocument>(),
);
