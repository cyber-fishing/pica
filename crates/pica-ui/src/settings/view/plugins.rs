use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};

use super::{SettingsPanel, choice_row};
use crate::components::Switch;
use crate::i18n;
use crate::official_plugins::{Contribution, OfficialPlugin, PLUGINS};
use crate::theme::Theme;

impl SettingsPanel {
    pub(super) fn plugins_match(&self, query: &str) -> bool {
        PLUGINS.iter().any(|plugin| plugin_matches(plugin, query))
    }

    pub(super) fn plugins_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let mut content = div().flex().flex_col().gap(px(theme.shell.space_md));
        let query = self.query.trim().to_lowercase();
        let matches_section = [
            super::SettingsSection::Plugins.title(),
            super::SettingsSection::Plugins.description(),
        ]
        .iter()
        .any(|text| text.to_lowercase().contains(&query));
        for plugin in PLUGINS
            .iter()
            .filter(|plugin| matches_section || plugin_matches(plugin, &query))
        {
            let label = i18n::tr(plugin.title_key);
            let panel = cx.weak_entity();
            let enabled = self.draft.plugins.enabled(plugin.id);
            content = content.child(choice_row(
                plugin.id,
                label.clone(),
                i18n::tr(plugin.description_key),
                Switch::new(plugin.id)
                    .checked(enabled)
                    .accessibility_label(label)
                    .on_change(move |enabled, _, cx| {
                        let _ = panel.update(cx, |this, cx| {
                            this.set_plugin_enabled(plugin.id, enabled, cx);
                        });
                    })
                    .into_any_element(),
                &theme,
                cx.listener(|this, _, _, cx| {
                    this.set_plugin_enabled(plugin.id, false, cx);
                }),
            ));
            if enabled {
                for item in plugin.contributions {
                    if let Contribution::Settings { render, .. } = item {
                        content = content.child(render(self, cx));
                    }
                }
            }
        }
        content.into_any_element()
    }

    /// Changes a draft plugin choice until the user saves settings.
    pub fn set_plugin_enabled(&mut self, plugin: &str, enabled: bool, cx: &mut Context<Self>) {
        self.draft.plugins.set_enabled(plugin, enabled);
        if plugin == crate::shell::feishu::PLUGIN.id && !enabled {
            self.feishu_probe.reset();
        }
        self.clear_resolved_conflicts();
        self.error = None;
        self.status = None;
        cx.notify();
    }
}

fn plugin_matches(plugin: &OfficialPlugin, query: &str) -> bool {
    let matches = |key| i18n::tr(key).to_lowercase().contains(query);
    matches(plugin.title_key)
        || matches(plugin.description_key)
        || plugin.contributions.iter().any(|item| match item {
            Contribution::Settings { search_keys, .. } => search_keys.iter().copied().any(matches),
            _ => false,
        })
}
