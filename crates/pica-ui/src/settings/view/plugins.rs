use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{SettingsPanel, SettingsSection};
use crate::components::{Button, Icon, Switch};
use crate::i18n;
use crate::official_plugins::{Contribution, OfficialPlugin, PLUGINS, PluginCategory};
use crate::theme::Theme;

impl SettingsPanel {
    pub(super) fn plugins_match(&self, query: &str) -> bool {
        PLUGINS.iter().any(|plugin| plugin_matches(plugin, query))
    }

    pub(super) fn plugins_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let query = self.query.trim().to_lowercase();
        let narrow_search = !query.is_empty()
            && ![
                SettingsSection::Plugins.title(),
                SettingsSection::Plugins.description(),
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(&query));
        let enabled_only = self.enabled_plugins_only;
        let mut content = div().flex().flex_col().gap(px(shell.space_lg)).child(
            div().flex().child(
                Button::new("plugins-enabled-only")
                    .ghost()
                    .small()
                    .label(i18n::tr("settings.plugins_enabled_only"))
                    .selected(enabled_only)
                    .toggled(enabled_only)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.enabled_plugins_only = !this.enabled_plugins_only;
                        cx.notify();
                    })),
            ),
        );
        let mut shown = false;
        for category in PluginCategory::ALL {
            let mut plugins = PLUGINS
                .iter()
                .filter(|plugin| {
                    plugin.category == category
                        && (!narrow_search || plugin_matches(plugin, &query))
                        && (!enabled_only || self.draft.plugins.enabled(plugin.id))
                })
                .peekable();
            if plugins.peek().is_none() {
                continue;
            }
            shown = true;
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .child(
                        div()
                            .id(category.title_key())
                            .role(Role::Heading)
                            .text_size(px(shell.ui_font_size_title))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(i18n::tr(category.title_key())),
                    )
                    .children(
                        plugins.map(|plugin| self.plugin_row(plugin, narrow_search, &theme, cx)),
                    ),
            );
        }
        if !shown && enabled_only {
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_sm))
                    .child(i18n::tr("settings.plugins_empty_enabled"))
                    .child(
                        div().child(
                            Button::new("plugins-show-all")
                                .label(i18n::tr("settings.plugins_show_all"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.enabled_plugins_only = false;
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }
        content.into_any_element()
    }

    fn plugin_row(
        &self,
        plugin: &'static OfficialPlugin,
        narrow_search: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let shell = theme.shell;
        let label = i18n::tr(plugin.title_key);
        let enabled = self.draft.plugins.enabled(plugin.id);
        let has_settings = plugin
            .contributions
            .iter()
            .any(|item| matches!(item, Contribution::Settings { .. }));
        let open = has_settings
            && enabled
            && (narrow_search || self.open_plugin_configuration == Some(plugin.id));
        let panel = cx.weak_entity();
        let mut row = div()
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .py(px(shell.space_sm))
            .border_t_1()
            .border_color(shell.border)
            .child(
                div()
                    .flex()
                    .gap(px(shell.space_md))
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(shell.space_xs))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(label.clone()))
                            .child(i18n::tr(plugin.description_key))
                            .child(
                                div()
                                    .text_size(px(shell.ui_font_size_small))
                                    .text_color(shell.text_muted)
                                    .child(i18n::tr(plugin.use_hint_key)),
                            ),
                    )
                    .child(
                        Switch::new(plugin.id)
                            .checked(enabled)
                            .accessibility_label(label)
                            .on_change(move |enabled, _, cx| {
                                let _ = panel.update(cx, |this, cx| {
                                    this.set_plugin_enabled(plugin.id, enabled, cx);
                                });
                            }),
                    ),
            );
        if enabled && has_settings && !narrow_search {
            let title = i18n::tr(if open {
                "settings.plugin_hide_settings"
            } else {
                "settings.plugin_show_settings"
            });
            row = row.child(
                div().child(
                    Button::new(format!("plugin-settings-{}", plugin.id))
                        .ghost()
                        .small()
                        .icon(if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        })
                        .label(title)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_plugin_configuration = (!open).then_some(plugin.id);
                            cx.notify();
                        })),
                ),
            );
        }
        if open {
            row = row.child(
                div()
                    .id(format!("plugin-configuration-{}", plugin.id))
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_sm))
                    .children(plugin.contributions.iter().filter_map(|item| match item {
                        Contribution::Settings { render, .. } => Some(render(self, cx)),
                        _ => None,
                    })),
            );
        }
        row
    }

    /// Changes a draft plugin choice until the user saves settings.
    pub fn set_plugin_enabled(&mut self, plugin: &str, enabled: bool, cx: &mut Context<Self>) {
        self.draft.plugins.set_enabled(plugin, enabled);
        if let Some(plugin) = PLUGINS.iter().find(|item| item.id == plugin) {
            if enabled
                && plugin
                    .contributions
                    .iter()
                    .any(|item| matches!(item, Contribution::Settings { .. }))
            {
                self.open_plugin_configuration = Some(plugin.id);
            } else if !enabled && self.open_plugin_configuration == Some(plugin.id) {
                self.open_plugin_configuration = None;
            }
        }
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
        || matches(plugin.use_hint_key)
        || matches(plugin.category.title_key())
        || plugin.contributions.iter().any(|item| match item {
            Contribution::Settings { search_keys, .. } => search_keys.iter().copied().any(matches),
            item => item
                .command()
                .is_some_and(|command| command.title().to_lowercase().contains(query)),
        })
}
