use std::rc::Rc;

use pica_workbench::plugin_doctor::map_official_contributions;
use pica_workbench::plugin_host::{PluginHealthSeverity, PluginRuntimeStatus};
use pica_workbench::plugin_packs::PackSource;
use pica_workbench::plugins::{OFFICIAL_PLUGINS, PluginCategory, ids as plugin_ids};
use rune::{Color, El, col, el, row, text};

use crate::i18n::{tr, tr_fmt};
use crate::setting_item::{self, SettingItemMeta, TextItemOptions};
use crate::settings::{FeishuProbeState, PanelLens, SettingsPanel};
use crate::theme::WorkbenchTheme;

use super::plugins_doctor_ui::{
    contribution_badges_row, doctor_summary_banner, external_plugins_doctor_subsection,
};
use super::{SettingsSection, section_block, small_button};

/// Builds the Plugins section with bundled plugins in 5 categories plus
/// expandable configuration cards for Feishu and Note Media.
/// (MCP UI entry points are intentionally omitted in favor of the local `pica` CLI control plane.)
pub(crate) fn plugins_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let query = panel.search_query().trim().to_ascii_lowercase();
    let mut block = section_block(
        tr("settings.section_plugins"),
        tr("settings.section_plugins_description"),
        theme,
    )
    .child(doctor_summary_banner(
        panel.plugin_doctor_report(),
        theme,
        Rc::clone(&lens),
    ));

    for category in PluginCategory::ALL {
        let plugins: Vec<_> = OFFICIAL_PLUGINS
            .iter()
            .filter(|p| p.category == category && SettingsSection::matches_plugin(&query, p))
            .collect();
        if plugins.is_empty() {
            continue;
        }
        block = block.child(
            text(tr(category.title_key()))
                .font(theme.heading_md)
                .color(theme.ink)
                .pt(8.0),
        );
        for plugin in plugins {
            let id = plugin.id;
            let plugin_name = tr(plugin.title_key);
            let plugin_desc = tr(plugin.description_key);
            let enabled = panel.draft().plugins.enabled(id);
            let toggle_lens = Rc::clone(&lens);
            let has_config = matches!(id, plugin_ids::FEISHU | plugin_ids::NOTE_MEDIA);
            let expanded = panel.expanded_plugin() == Some(id);

            let mut right = row().items_center().gap(6.0);
            if id == plugin_ids::BACKUP_SYNC && enabled {
                let open_backup_lens = Rc::clone(&lens);
                right = right.child(small_button(
                    "settings-plugin-open-backup".to_owned(),
                    tr("settings.plugin_open_backup_settings"),
                    theme,
                    move |host, tx| {
                        let panel = open_backup_lens(host);
                        panel.clear_search();
                        panel.set_active_section(SettingsSection::Backup);
                        tx.scroll_to_instant(crate::settings::SETTINGS_BODY_KEY, 0.0, 0.0);
                    },
                ));
            }
            if id == plugin_ids::AI_PROMPTS && enabled {
                let open_prompts_lens = Rc::clone(&lens);
                right = right.child(small_button(
                    "settings-plugin-open-ai-prompts".to_owned(),
                    tr("settings.plugin_open_ai_prompts_settings"),
                    theme,
                    move |host, tx| {
                        let panel = open_prompts_lens(host);
                        panel.clear_search();
                        panel.set_active_section(SettingsSection::AiPrompts);
                        tx.scroll_to_instant(crate::settings::SETTINGS_BODY_KEY, 0.0, 0.0);
                    },
                ));
            }
            if has_config && enabled {
                let expand_lens = Rc::clone(&lens);
                right = right.child(small_button(
                    format!("settings-plugin-cfg-{id}"),
                    if expanded {
                        tr("settings.plugin_hide_settings")
                    } else {
                        tr("settings.plugin_show_settings")
                    },
                    theme,
                    move |host, _tx| {
                        expand_lens(host).toggle_expanded_plugin(id);
                    },
                ));
            }
            right = right.child(
                crate::theme::pica_switch(
                    enabled,
                    plugin_name.clone(),
                    false,
                    false,
                    theme,
                    move |host| {
                        toggle_lens(host).set_plugin_enabled(id, !enabled);
                    },
                )
                .key(format!("settings-plugin-toggle-{id}")),
            );

            let mut card = col()
                .key(format!("settings-plugin-card-{id}"))
                .w_full()
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(text(plugin_name).font(theme.heading_sm).color(theme.ink))
                                .child(
                                    text(plugin_desc)
                                        .font(theme.detail)
                                        .color(theme.muted)
                                        .wrap_anywhere(),
                                )
                                .child(contribution_badges_row(
                                    &map_official_contributions(id, plugin.contributions),
                                    theme,
                                )),
                        )
                        .child(right),
                );

            if expanded && enabled {
                match id {
                    plugin_ids::FEISHU => {
                        card = card.child(feishu_config_card(panel, theme, Rc::clone(&lens)));
                    }
                    plugin_ids::NOTE_MEDIA => {
                        let hint = tr_fmt!(
                            "settings.note_media_assets_hint",
                            dir => pica_workspace::MANAGED_MEDIA_DIR;
                            "Media files are managed automatically."
                        );
                        card = card.child(
                            text(hint)
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere(),
                        );
                    }
                    _ => {}
                }
            }
            block = block.child(card);
        }
    }

    block = block
        .child(layer0_packs_subsection(
            panel,
            theme,
            Rc::clone(&lens),
            &query,
        ))
        .child(layer1_sandbox_subsection(
            panel,
            theme,
            Rc::clone(&lens),
            &query,
        ))
        .child(external_plugins_doctor_subsection(panel, theme, lens));
    block
}

fn layer0_packs_subsection<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
    query: &str,
) -> El {
    let reload_lens = Rc::clone(&lens);
    let mut section = col()
        .key("settings-plugins-layer0")
        .w_full()
        .gap(8.0)
        .pt(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(tr("settings.plugins_layer0_title"))
                                .font(theme.heading_sm)
                                .color(theme.ink),
                        )
                        .child(
                            text(tr("settings.plugins_layer0_description"))
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere(),
                        ),
                )
                .child(small_button(
                    "settings-plugins-reload-packs".to_owned(),
                    tr("settings.plugins_layer0_reload"),
                    theme,
                    move |host, _tx| {
                        reload_lens(host).reload_plugin_packs(None, None);
                    },
                )),
        );

    let packs: Vec<_> = panel
        .pack_registry()
        .packs()
        .iter()
        .filter(|pack| {
            SettingsSection::Plugins.row_matches(
                query,
                &[super::PACK_TERMS, &pack.id, &pack.name, &pack.description],
            )
        })
        .collect();

    if packs.is_empty() && !SettingsSection::Plugins.row_matches(query, &[super::PACK_TERMS]) {
        return el();
    }
    if packs.is_empty() {
        return section.child(
            text(tr("settings.plugins_layer0_empty"))
                .key("settings-plugins-layer0-empty")
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    for pack in packs {
        let pack_id = pack.id.clone();
        let pack_name = pack.name.clone();
        let enabled = pack.enabled;
        let toggle_lens = Rc::clone(&lens);
        let toggle_id = pack_id.clone();
        let source_label = match pack.source {
            PackSource::UserConfig => tr("settings.plugins_pack_source_user"),
            PackSource::Workspace => tr("settings.plugins_pack_source_workspace"),
        };
        let memory = crate::plugins::format_plugin_bytes(pack.memory_bytes);
        let metrics_line = tr_fmt!(
            "settings.plugins_pack_metrics_line",
            version => pack.version,
            source => source_label,
            load_ms => format!("{:.2}", pack.load_ms),
            memory => memory,
            snippets => pack.snippet_count,
            templates => pack.template_count,
            presets => pack.export_preset_count;
            "Pack metrics"
        );

        let badge_label = if enabled {
            tr("settings.plugins_status_healthy")
        } else {
            tr("settings.plugins_status_disabled")
        };
        let badge_color = if enabled { theme.saved } else { theme.muted };

        let card = col()
            .key(format!("settings-pack-card-{pack_id}"))
            .w_full()
            .py(10.0)
            .gap(6.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.55))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .items_center()
                                    .gap(8.0)
                                    .child(
                                        text(pack_name.clone())
                                            .font(theme.label_sm)
                                            .color(theme.ink),
                                    )
                                    .child(status_pill(
                                        format!("settings-pack-status-{pack_id}"),
                                        badge_label,
                                        badge_color,
                                        theme,
                                    )),
                            )
                            .child(
                                text(pack.description.clone())
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            )
                            .child(
                                text(metrics_line)
                                    .key(format!("settings-pack-metrics-{pack_id}"))
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(
                        crate::theme::pica_switch(
                            enabled,
                            pack_name,
                            false,
                            false,
                            theme,
                            move |host| {
                                toggle_lens(host).set_pack_enabled(&toggle_id, !enabled);
                            },
                        )
                        .key(format!("settings-pack-toggle-{pack_id}")),
                    ),
            );
        section = section.child(card);
    }
    section
}

fn layer1_sandbox_subsection<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
    query: &str,
) -> El {
    let mut section = col()
        .key("settings-plugins-layer1")
        .w_full()
        .gap(8.0)
        .pt(12.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(tr("settings.plugins_layer1_title"))
                        .font(theme.heading_sm)
                        .color(theme.ink),
                )
                .child(
                    text(tr("settings.plugins_layer1_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );

    let summaries: Vec<_> = panel
        .sandbox_plugin_summaries()
        .into_iter()
        .filter(|summary| {
            let m = &summary.manifest;
            SettingsSection::Plugins.row_matches(
                query,
                &[super::SANDBOX_TERMS, &m.id, &m.name, &m.description],
            )
        })
        .collect();

    if summaries.is_empty() && !SettingsSection::Plugins.row_matches(query, &[super::SANDBOX_TERMS])
    {
        return el();
    }
    for summary in summaries {
        let id = summary.manifest.id.clone();
        let name = summary.manifest.name.clone();
        let metrics = &summary.metrics;
        let enabled = matches!(metrics.status, PluginRuntimeStatus::Enabled);
        let paused_reason = metrics.paused_reason().map(str::to_owned);
        let memory = crate::plugins::format_plugin_bytes(metrics.memory_bytes);
        let metrics_line = tr_fmt!(
            "settings.plugins_metrics_line",
            load_ms => format!("{:.2}", metrics.load_ms),
            avg_ms => format!("{:.2}", metrics.avg_call_ms),
            p95_ms => format!("{:.2}", metrics.p95_call_ms),
            max_ms => format!("{:.2}", metrics.max_call_ms),
            memory => memory,
            timeouts => metrics.timeout_count;
            "Plugin metrics"
        );

        let (badge_label, badge_color) = match metrics.health() {
            PluginHealthSeverity::Healthy => (tr("settings.plugins_status_healthy"), theme.saved),
            PluginHealthSeverity::Warning => (tr("settings.plugins_status_slow"), theme.warning),
            PluginHealthSeverity::Paused => (tr("settings.plugins_status_paused"), theme.error),
            PluginHealthSeverity::Disabled => (tr("settings.plugins_status_disabled"), theme.muted),
        };

        let toggle_lens = Rc::clone(&lens);
        let toggle_id = id.clone();
        let mut right = row().items_center().gap(6.0);
        if paused_reason.is_some() {
            let resume_lens = Rc::clone(&lens);
            let resume_id = id.clone();
            right = right.child(small_button(
                format!("settings-sandbox-resume-{id}"),
                tr("settings.plugins_resume"),
                theme,
                move |host, _tx| {
                    resume_lens(host).set_sandbox_plugin_enabled(&resume_id, true);
                },
            ));
        }
        right = right.child(
            crate::theme::pica_switch(enabled, name.clone(), false, false, theme, move |host| {
                toggle_lens(host).set_sandbox_plugin_enabled(&toggle_id, !enabled);
            })
            .key(format!("settings-sandbox-toggle-{id}")),
        );

        let mut card = col()
            .key(format!("settings-sandbox-card-{id}"))
            .w_full()
            .py(10.0)
            .gap(6.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.55))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .items_center()
                                    .gap(8.0)
                                    .child(text(name).font(theme.label_sm).color(theme.ink))
                                    .child(status_pill(
                                        format!("settings-sandbox-status-{id}"),
                                        badge_label,
                                        badge_color,
                                        theme,
                                    )),
                            )
                            .child(
                                text(summary.manifest.description.clone())
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            )
                            .child(
                                text(metrics_line)
                                    .key(format!("settings-sandbox-metrics-{id}"))
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(right),
            );

        if let Some(reason) = paused_reason {
            card = card.child(
                text(reason)
                    .key(format!("settings-sandbox-paused-reason-{id}"))
                    .font(theme.detail)
                    .color(theme.error)
                    .wrap_anywhere(),
            );
        } else if enabled && let Some(ui_node) = panel.sandbox_last_ui(&id) {
            let action_lens = Rc::clone(&lens);
            let action_plugin_id = id.clone();
            card = card.child(
                col()
                    .key(format!("settings-sandbox-preview-{id}"))
                    .w_full()
                    .pt(4.0)
                    .child(crate::plugins::render_plugin_ui_node_with_action(
                        ui_node,
                        theme,
                        move |host: &mut S, action: String, tx: &mut rune::Tx| {
                            action_lens(host).trigger_sandbox_ui_button(
                                &action_plugin_id,
                                &action,
                                tx,
                            );
                        },
                    )),
            );
        }
        section = section.child(card);
    }
    section
}

fn status_pill(key: String, label: String, color: Color, theme: WorkbenchTheme) -> El {
    row()
        .key(key)
        .items_center()
        .child(text(label).font(theme.caption).color(color))
}

fn feishu_config_card<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let probe_lens = Rc::clone(&lens);
    let cancel_lens = Rc::clone(&lens);
    let is_checking = matches!(panel.feishu_probe(), FeishuProbeState::Checking);
    let (probe_msg, probe_color) = match panel.feishu_probe() {
        FeishuProbeState::Idle => (tr("settings.feishu_ready"), theme.muted),
        FeishuProbeState::Checking => (tr("settings.feishu_checking"), theme.info),
        FeishuProbeState::Done(Ok(version)) => (
            tr_fmt!(
                "settings.feishu_connected",
                version => version;
                "Connected"
            ),
            theme.saved,
        ),
        FeishuProbeState::Done(Err(err)) => (err.clone(), theme.error),
    };
    let probe_action = if is_checking {
        small_button(
            "settings-feishu-probe-cancel",
            tr("settings.feishu_cancel"),
            theme,
            move |host, _tx| {
                cancel_lens(host).cancel_feishu_probe();
            },
        )
    } else {
        small_button(
            "settings-feishu-probe",
            tr("settings.feishu_check"),
            theme,
            move |host, _tx| {
                probe_lens(host).start_feishu_probe();
            },
        )
    };
    let cli_edit_l = Rc::clone(&lens);
    let cli_chg_l = Rc::clone(&lens);
    let cli_item = setting_item::text_item(
        SettingItemMeta::new("settings-feishu-cli-path", tr("settings.feishu_cli_path"))
            .description(tr("settings.feishu_cli_path_description"))
            .stacked()
            .trailing_action(probe_action),
        &panel.core_form().feishu_cli_path,
        TextItemOptions::default(),
        theme,
        move |host| &mut cli_edit_l(host).core_form_mut().feishu_cli_path,
        move |host, _tx| {
            cli_chg_l(host).preview_draft();
        },
    );
    col()
        .w_full()
        .min_w(0.0)
        .pt(6.0)
        .gap(8.0)
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(cli_item)
        .child(
            text(probe_msg)
                .key("settings-feishu-probe-status")
                .font(theme.detail)
                .color(probe_color)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}
