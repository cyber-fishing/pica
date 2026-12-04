//! Capabilities contributed by official plugins bundled with the desktop app.

use gpui::App;
use pica_settings::PluginSettings;

use crate::action_registry::{
    FEISHU_CREATE_ID, FEISHU_DIFF_ID, FEISHU_IMPORT_ID, FEISHU_LINK_ID, FEISHU_SYNC_ID,
    FEISHU_UNLINK_ID,
};
use crate::settings::SettingsManager;

pub(crate) struct OfficialPlugin {
    pub id: &'static str,
    pub title_key: &'static str,
    pub description_key: &'static str,
    pub actions: &'static [&'static str],
    pub setting: fn(&PluginSettings) -> bool,
    pub set_enabled: fn(&mut PluginSettings, bool),
}

impl OfficialPlugin {
    pub(crate) fn enabled(&self, cx: &App) -> bool {
        SettingsManager::global(cx)
            .is_some_and(|manager| (self.setting)(&manager.read(cx).settings().plugins))
    }
}

pub(crate) const FEISHU: OfficialPlugin = OfficialPlugin {
    id: "feishu",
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
    setting: |plugins| plugins.feishu,
    set_enabled: |plugins, enabled| plugins.feishu = enabled,
};

pub(crate) const PLUGINS: &[OfficialPlugin] = &[FEISHU];

pub(crate) fn action_available(id: &str, cx: &App) -> bool {
    PLUGINS
        .iter()
        .find(|plugin| plugin.actions.contains(&id))
        .is_none_or(|plugin| plugin.enabled(cx))
}
