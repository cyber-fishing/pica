//! Capabilities contributed by official plugins bundled with the desktop app.

use gpui::{App, Global};
use pica_settings::PluginSettings;

use crate::action_registry::{
    FEISHU_CREATE_ID, FEISHU_DIFF_ID, FEISHU_IMPORT_ID, FEISHU_LINK_ID, FEISHU_SYNC_ID,
    FEISHU_UNLINK_ID, FORMAT_DOCUMENT_ID,
};

/// The committed activation state for menus, views and action dispatch.
pub(crate) struct ActivePlugins(pub PluginSettings);

impl Global for ActivePlugins {}

impl ActivePlugins {
    pub(crate) fn current(cx: &App) -> PluginSettings {
        cx.try_global::<Self>()
            .map_or_else(PluginSettings::default, |active| active.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginId {
    Feishu,
    Formatter,
    CodeHighlighting,
    Mermaid,
}

impl PluginId {
    pub(crate) const ALL: [Self; 4] = [
        Self::Feishu,
        Self::Formatter,
        Self::CodeHighlighting,
        Self::Mermaid,
    ];

    pub(crate) fn setting(self, settings: &PluginSettings) -> bool {
        match self {
            Self::Feishu => settings.feishu,
            Self::Formatter => settings.formatter,
            Self::CodeHighlighting => settings.code_highlighting,
            Self::Mermaid => settings.mermaid,
        }
    }

    pub(crate) fn setting_mut(self, settings: &mut PluginSettings) -> &mut bool {
        match self {
            Self::Feishu => &mut settings.feishu,
            Self::Formatter => &mut settings.formatter,
            Self::CodeHighlighting => &mut settings.code_highlighting,
            Self::Mermaid => &mut settings.mermaid,
        }
    }
}

pub(crate) struct OfficialPlugin {
    pub id: PluginId,
    pub key: &'static str,
    pub title_key: &'static str,
    pub description_key: &'static str,
    pub actions: &'static [&'static str],
}

impl OfficialPlugin {
    pub(crate) fn enabled(&self, cx: &App) -> bool {
        self.id.setting(&ActivePlugins::current(cx))
    }
}

pub(crate) const FEISHU: OfficialPlugin = OfficialPlugin {
    id: PluginId::Feishu,
    key: "feishu",
    title_key: "settings.plugin_feishu",
    description_key: "settings.plugin_feishu_description",
    actions: &[
        FEISHU_IMPORT_ID,
        FEISHU_SYNC_ID,
        FEISHU_UNLINK_ID,
        FEISHU_LINK_ID,
        FEISHU_DIFF_ID,
        FEISHU_CREATE_ID,
    ],
};

pub(crate) const FORMATTER: OfficialPlugin = OfficialPlugin {
    id: PluginId::Formatter,
    key: "formatter",
    title_key: "settings.plugin_formatter",
    description_key: "settings.plugin_formatter_description",
    actions: &[FORMAT_DOCUMENT_ID],
};

#[cfg(feature = "syntax-highlighting")]
const CODE_HIGHLIGHTING: OfficialPlugin = OfficialPlugin {
    id: PluginId::CodeHighlighting,
    key: "code-highlighting",
    title_key: "settings.plugin_code_highlighting",
    description_key: "settings.plugin_code_highlighting_description",
    actions: &[],
};

const MERMAID: OfficialPlugin = OfficialPlugin {
    id: PluginId::Mermaid,
    key: "mermaid",
    title_key: "settings.plugin_mermaid",
    description_key: "settings.plugin_mermaid_description",
    actions: &[],
};

pub(crate) const PLUGINS: &[OfficialPlugin] = &[
    FORMATTER,
    #[cfg(feature = "syntax-highlighting")]
    CODE_HIGHLIGHTING,
    MERMAID,
    FEISHU,
];

pub(crate) fn action_available(id: &str, cx: &App) -> bool {
    PLUGINS
        .iter()
        .find(|plugin| plugin.actions.contains(&id))
        .is_none_or(|plugin| plugin.enabled(cx))
}
