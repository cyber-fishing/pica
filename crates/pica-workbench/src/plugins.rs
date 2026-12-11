//! Bundled official plugin catalog for Pica.
//!
//! The canonical 16-entry [`OFFICIAL_PLUGINS`] table lives in
//! [`pica_settings::official_plugins`] so `pica-workbench`, `pica-ui`, and
//! `pica-cli` consume one single source of truth with zero cross-crate drift.
//! This module re-exports the catalog and validates its localization keys and
//! action IDs against `pica-workbench`.

pub use pica_settings::official_plugins::{
    ContributionPoint, LAYER1_REFERENCE_PLUGINS, OFFICIAL_PLUGINS, PluginCategory,
    PluginDescriptor, ReferenceSandboxPluginInfo, WorkbenchPanel, action_available,
    all_plugins_enabled, default_enabled_for_plugin, ids, panel_available, plugin_by_id,
};

#[cfg(test)]
mod tests {
    use super::*;
    use pica_settings::PluginSettings;

    #[test]
    fn all_official_plugins_have_valid_unique_ids_actions_and_keys() {
        assert_eq!(OFFICIAL_PLUGINS.len(), 16);
        let mut seen_ids = std::collections::BTreeSet::new();
        for plugin in OFFICIAL_PLUGINS {
            assert!(
                seen_ids.insert(plugin.id),
                "duplicate plugin id {}",
                plugin.id
            );
            assert!(
                !plugin.contributions.is_empty(),
                "plugin {} must declare at least one unified contribution point",
                plugin.id
            );
            for &action_id in plugin.actions {
                assert!(
                    crate::actions::action_by_id(action_id).is_some(),
                    "plugin {} references unknown action id '{action_id}'",
                    plugin.id
                );
            }
            for key in [
                plugin.title_key,
                plugin.description_key,
                plugin.use_hint_key,
            ] {
                assert!(
                    crate::i18n::try_translate(crate::i18n::ENGLISH, key).is_some(),
                    "missing en key {key}"
                );
                assert!(
                    crate::i18n::try_translate(crate::i18n::SIMPLIFIED_CHINESE, key).is_some(),
                    "missing zh-CN key {key}"
                );
            }
        }
        for key in [
            "settings.plugins_layer0_title",
            "settings.plugins_layer0_description",
            "settings.plugins_layer0_empty",
            "settings.plugins_layer0_reload",
            "settings.plugins_layer1_title",
            "settings.plugins_layer1_description",
            "settings.plugins_status_paused",
            "settings.plugins_status_slow",
            "settings.plugins_status_healthy",
            "settings.plugins_status_disabled",
            "settings.plugins_resume",
            "settings.plugins_metrics_line",
            "settings.plugins_pack_metrics_line",
            "settings.plugins_pack_source_user",
            "settings.plugins_pack_source_workspace",
        ] {
            assert!(
                crate::i18n::try_translate(crate::i18n::ENGLISH, key).is_some(),
                "missing en key {key}"
            );
            assert!(
                crate::i18n::try_translate(crate::i18n::SIMPLIFIED_CHINESE, key).is_some(),
                "missing zh-CN key {key}"
            );
        }
    }

    #[test]
    fn gating_respects_all_plugins_off_contract() {
        let off = PluginSettings::new();
        assert!(panel_available(WorkbenchPanel::Files, &off));
        assert!(!panel_available(WorkbenchPanel::Search, &off));
        assert!(!panel_available(WorkbenchPanel::Publish, &off));
        assert!(action_available(crate::actions::OPEN_SETTINGS_ID, &off));
        assert!(!action_available(crate::actions::EXPORT_DOCUMENT_ID, &off));

        let on = all_plugins_enabled();
        assert!(panel_available(WorkbenchPanel::Search, &on));
        assert!(panel_available(WorkbenchPanel::Publish, &on));
        assert!(action_available(crate::actions::EXPORT_DOCUMENT_ID, &on));
    }
}
