use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};
use pica_settings::PluginSettings;

use super::{SettingsPanel, choice_row};
use crate::components::Switch;
use crate::i18n;
use crate::official_plugins::{OfficialPlugin, PLUGINS};
use crate::theme::Theme;

impl SettingsPanel {
    pub(super) fn plugins_match(&self, query: &str) -> bool {
        PLUGINS
            .iter()
            .flat_map(|plugin| [plugin.title_key, plugin.description_key])
            .chain(["settings.feishu_cli_path", "settings.feishu_check"])
            .any(|key| i18n::tr(key).to_lowercase().contains(query))
    }

    pub(super) fn plugins_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let switches = PLUGINS.iter().map(|plugin| {
            let label = i18n::tr(plugin.title_key);
            let panel = cx.weak_entity();
            choice_row(
                plugin.id,
                label.clone(),
                i18n::tr(plugin.description_key),
                Switch::new(plugin.id)
                    .checked((plugin.setting)(&self.draft.plugins))
                    .accessibility_label(label)
                    .on_change(move |enabled, _, cx| {
                        let _ = panel.update(cx, |this, cx| {
                            this.set_plugin_enabled(plugin, enabled, cx);
                        });
                    })
                    .into_any_element(),
                &theme,
                cx.listener(|this, _, _, cx| {
                    this.set_plugin_enabled(
                        plugin,
                        (plugin.setting)(&PluginSettings::default()),
                        cx,
                    );
                }),
            )
        });
        let content = div()
            .flex()
            .flex_col()
            .gap(px(theme.shell.space_md))
            .children(switches);
        let details = self.draft.plugins.feishu.then(|| self.feishu_section(cx));
        content.children(details).into_any_element()
    }

    fn set_plugin_enabled(
        &mut self,
        plugin: &OfficialPlugin,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        (plugin.set_enabled)(&mut self.draft.plugins, enabled);
        if !self.draft.plugins.feishu {
            self.feishu_probe.reset();
        }
        self.clear_resolved_conflicts();
        self.error = None;
        self.status = None;
        cx.notify();
    }
}
