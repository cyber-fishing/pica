//! Unified contribution badges, single-source Plugin Doctor summary banner, and
//! external (`plugin.toml`) capability/health cards for Settings → Plugins.

use std::rc::Rc;

use pica_workbench::plugin_doctor::{
    CapabilityRisk, ContributionKind, DoctorHealth, PluginDoctorEntry, PluginDoctorReport,
};
use rune::{El, col, row, text};

use crate::i18n::{tr, tr_fmt};
use crate::settings::{PanelLens, SettingsPanel};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, notice_banner, status_badge};

use super::small_button;

/// Renders compact contribution tags (`校验规则`, `格式化`, `导出`, `UI 面板`, ...)
/// derived from the single-source `pica_workbench::plugin_doctor` catalog.
pub(super) fn contribution_badges_row(
    contributions: &[ContributionKind],
    theme: WorkbenchTheme,
) -> El {
    let mut strip = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(4.0);
    for &kind in contributions {
        strip = strip.child(
            status_badge(tr(kind.label_key()), Tone::Subtle, theme)
                .px(5.0)
                .py(1.0)
                .radius(4.0),
        );
    }
    strip
}

/// Renders the calm Plugin Doctor summary strip at the top of Settings → Plugins.
pub(super) fn doctor_summary_banner<S: 'static>(
    report: Option<&PluginDoctorReport>,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let refresh_lens = Rc::clone(&lens);
    let refresh_btn = small_button(
        "settings-plugins-doctor-refresh".to_owned(),
        tr("settings.plugins_layer0_reload"),
        theme,
        move |host, _tx| {
            let p = refresh_lens(host);
            p.reload_plugin_packs(None, None);
            p.refresh_plugin_doctor(None, None);
        },
    );

    let Some(report) = report else {
        return row()
            .key("settings-plugins-doctor-bar")
            .w_full()
            .items_center()
            .justify_end()
            .child(refresh_btn);
    };

    let s = report.summary;
    let total_issues = s.warnings + s.errors + s.discovery_issues;
    let (msg, tone) = if total_issues == 0 {
        (
            tr_fmt!(
                "plugins_runtime.doctor_summary_ok",
                healthy => s.healthy,
                disabled => s.disabled;
                "Plugin health OK"
            ),
            Tone::Success,
        )
    } else {
        (
            tr_fmt!(
                "plugins_runtime.doctor_summary_issues",
                healthy => s.healthy,
                warnings => s.warnings,
                errors => s.errors + s.discovery_issues;
                "Plugin health warnings"
            ),
            if s.errors + s.discovery_issues > 0 {
                Tone::Danger
            } else {
                Tone::Warning
            },
        )
    };

    row()
        .key("settings-plugins-doctor-bar")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(col().grow(1.0).min_w(0.0).child(notice_banner(
            "settings-plugins-doctor-notice",
            msg,
            tone,
            theme,
        )))
        .child(refresh_btn)
}

/// Renders discovered external Layer 1/2 (`plugin.toml`) plugins from the
/// shared [`PluginDoctorReport`] with human-readable capability summaries,
/// trust/health status, and expandable technical details.
pub(super) fn external_plugins_doctor_subsection<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let Some(report) = panel.plugin_doctor_report() else {
        return rune::el();
    };
    let external: Vec<&PluginDoctorEntry> = report
        .plugins
        .iter()
        .filter(|e| e.layer.ends_with("-external"))
        .collect();
    if external.is_empty() && report.discovery_issues.is_empty() {
        return rune::el();
    }

    let mut section = col()
        .key("settings-plugins-external")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(12.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(tr("plugins_runtime.plugins_external_title"))
                        .font(theme.heading_sm)
                        .color(theme.ink),
                )
                .child(
                    text(tr("plugins_runtime.plugins_external_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );

    for (idx, issue) in report.discovery_issues.iter().enumerate() {
        section = section.child(
            notice_banner(
                "settings-plugin-discovery-issue",
                format!("{} · {}", issue.path, issue.reason),
                Tone::Danger,
                theme,
            )
            .key(format!("settings-plugin-discovery-issue-{idx}")),
        );
    }

    for entry in external {
        section = section.child(external_plugin_card(panel, entry, theme, Rc::clone(&lens)));
    }
    section
}

fn external_plugin_card<S: 'static>(
    panel: &SettingsPanel,
    entry: &PluginDoctorEntry,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let id = entry.id.clone();
    let expanded = panel.is_plugin_tech_expanded(&id);
    let enabled = panel.draft().plugins.enabled(&id);

    let (health_label, health_tone) = match entry.health {
        DoctorHealth::Healthy => (tr("settings.plugins_status_healthy"), Tone::Success),
        DoctorHealth::Disabled => (tr("settings.plugins_status_disabled"), Tone::Subtle),
        DoctorHealth::Warning => (tr(entry.trust_status.label_key()), Tone::Warning),
        DoctorHealth::Error => (tr("settings.plugins_status_paused"), Tone::Danger),
    };
    let risk_tone = match entry.risk {
        CapabilityRisk::High => Tone::Danger,
        CapabilityRisk::Medium => Tone::Warning,
        CapabilityRisk::Low => Tone::Subtle,
    };

    let toggle_lens = Rc::clone(&lens);
    let toggle_id = id.clone();
    let tech_lens = Rc::clone(&lens);
    let tech_id = id.clone();

    let mut header_badges = row().items_center().flex_wrap().gap(6.0).child(
        text(entry.name.clone())
            .font(theme.label_sm)
            .color(theme.ink),
    );
    if let Some(ver) = &entry.version {
        header_badges =
            header_badges.child(text(format!("v{ver}")).font(theme.micro).color(theme.muted));
    }
    header_badges = header_badges
        .child(status_badge(health_label, health_tone, theme))
        .child(status_badge(tr(entry.risk.label_key()), risk_tone, theme));

    let mut left_col = col().grow(1.0).min_w(0.0).gap(5.0).child(header_badges);

    if !entry.contributions.is_empty() {
        left_col = left_col.child(contribution_badges_row(&entry.contributions, theme));
    }

    if !entry.capabilities.is_empty() {
        let mut cap_list = col().w_full().min_w(0.0).gap(2.0);
        for cap in &entry.capabilities {
            cap_list = cap_list.child(
                text(format!("• {}", cap.summary))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );
        }
        left_col = left_col.child(cap_list);
    }

    if let Some(err) = &entry.last_error {
        left_col = left_col.child(
            text(err.clone())
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }

    let right_controls = row()
        .items_center()
        .gap(6.0)
        .child(small_button(
            format!("settings-ext-tech-{id}"),
            tr(if expanded {
                "plugins_runtime.hide_tech_details"
            } else {
                "plugins_runtime.show_tech_details"
            }),
            theme,
            move |host, _tx| tech_lens(host).toggle_plugin_tech_expanded(&tech_id),
        ))
        .child(
            crate::theme::pica_switch(
                enabled,
                entry.name.clone(),
                false,
                false,
                theme,
                move |host| {
                    toggle_lens(host).set_plugin_enabled(&toggle_id, !enabled);
                },
            )
            .key(format!("settings-ext-toggle-{id}")),
        );

    let mut card = col()
        .key(format!("settings-ext-card-{id}"))
        .w_full()
        .py(10.0)
        .gap(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.55))
        .child(
            row()
                .w_full()
                .items_start()
                .justify_between()
                .gap(12.0)
                .child(left_col)
                .child(right_controls),
        );

    if expanded {
        let raw_perms: Vec<&str> = entry
            .capabilities
            .iter()
            .map(|c| c.permission_id.as_str())
            .collect();
        let mut tech_box = col()
            .key(format!("settings-ext-tech-details-{id}"))
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(4.0)
            .radius(6.0)
            .fill(theme.sunken)
            .child(
                text(format!(
                    "ID: {} · {} · {}",
                    entry.id, entry.layer, entry.category
                ))
                .font(theme.mono_xs)
                .color(theme.muted)
                .wrap_anywhere(),
            );
        if !raw_perms.is_empty() {
            tech_box = tech_box.child(
                text(format!("permissions: {}", raw_perms.join(", ")))
                    .font(theme.mono_xs)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );
        }
        if let Some(hash) = &entry.content_hash {
            tech_box = tech_box.child(
                text(format!("sha256: {hash}"))
                    .font(theme.mono_xs)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );
        }
        if let Some(avg) = entry.avg_call_ms {
            tech_box = tech_box.child(
                text(format!(
                    "avg: {avg:.2} ms · mem: {}",
                    crate::plugins::format_plugin_bytes(entry.memory_bytes)
                ))
                .font(theme.mono_xs)
                .color(theme.muted),
            );
        }
        for chk in &entry.checks {
            tech_box = tech_box.child(
                text(format!(
                    "[{}] {}: {}",
                    chk.severity.slug(),
                    chk.check,
                    chk.message
                ))
                .font(theme.mono_xs)
                .color(match chk.severity {
                    DoctorHealth::Error => theme.error,
                    DoctorHealth::Warning => theme.warning,
                    _ => theme.muted,
                })
                .wrap_anywhere(),
            );
        }
        card = card.child(tech_box);
    }

    card
}
