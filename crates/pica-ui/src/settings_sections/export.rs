use std::rc::Rc;

use pica_export::{ExportFormat, RuntimeStatus};
use pica_workbench::export_model::format_label_key;
use pica_workbench::plugins::ids as plugin_ids;
use rune::{El, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize};

use crate::i18n::{tr, tr_fmt};
use crate::settings::{ExportHealthState, ExportQuickAction, PanelLens, SettingsPanel};
use crate::theme::WorkbenchTheme;

use super::section_block;

/// Builds the Export section: auto-checked runtime status with quick actions,
/// a visual Mermaid-style export pipeline diagram, all supported formats,
/// UI/CLI usage guide, and the last publish record.
pub(crate) fn export_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let publish_note = match panel.last_publish_summary() {
        Some(summary) => tr_fmt!(
            "settings.last_publish_record",
            summary => summary;
            "Last publish"
        ),
        None => tr("settings.no_publish_record"),
    };

    section_block(
        tr("settings.section_export"),
        tr("settings.section_export_description"),
        theme,
    )
    .child(runtime_actions_card(panel, theme, Rc::clone(&lens)))
    .child(pipeline_diagram(theme))
    .child(supported_formats_strip(theme))
    .child(usage_guide_card(theme))
    .child(
        text(publish_note)
            .key("settings-export-last-publish")
            .w_full()
            .min_w(0.0)
            .font(theme.detail)
            .color(theme.muted)
            .wrap_anywhere(),
    )
}

fn runtime_actions_card<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let kit = theme.kit();
    let health = panel.export_health();
    let is_checking = matches!(health, ExportHealthState::Checking);
    let (badge_label, badge_variant, status_text, status_color) = match health {
        ExportHealthState::Unchecked => (
            tr("settings.export_badge_unchecked"),
            BadgeVariant::Subtle,
            tr("settings.export_runtime_unchecked"),
            theme.muted,
        ),
        ExportHealthState::Checking => (
            tr("settings.export_badge_checking"),
            BadgeVariant::Subtle,
            tr("settings.export_runtime_checking"),
            theme.info,
        ),
        ExportHealthState::Checked(RuntimeStatus::Ready(ready)) => (
            tr("settings.export_badge_ready"),
            BadgeVariant::Success,
            tr_fmt!(
                "settings.export_runtime_ready",
                pandoc => ready.pandoc().version,
                typst => ready.typst().version;
                "Ready"
            ),
            theme.saved,
        ),
        ExportHealthState::Checked(status) => {
            let detail = status.problem().unwrap_or("runtime verification failed");
            (
                tr("settings.export_badge_unavailable"),
                BadgeVariant::Danger,
                tr_fmt!(
                    "settings.export_runtime_unavailable",
                    detail => detail;
                    "Unavailable"
                ),
                theme.error,
            )
        }
    };

    let recheck_lens = Rc::clone(&lens);
    let recheck_btn = Button::new(tr("settings.export_recheck"))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(is_checking)
        .on_press(move |host: &mut S| {
            recheck_lens(host).start_export_health_check();
        })
        .build(&kit)
        .key("settings-export-recheck");

    let doc_lens = Rc::clone(&lens);
    let doc_btn = Button::new(tr("settings.export_action_doc"))
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .on_press(move |host: &mut S| {
            doc_lens(host).requests_mut().export_command = Some(ExportQuickAction::Document);
        })
        .build(&kit)
        .key("settings-export-open-doc");

    let site_lens = Rc::clone(&lens);
    let site_btn = Button::new(tr("settings.export_action_site"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |host: &mut S| {
            site_lens(host).requests_mut().export_command = Some(ExportQuickAction::Site);
        })
        .build(&kit)
        .key("settings-export-open-site");

    let mut actions_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .flex_wrap()
        .child(doc_btn)
        .child(site_btn);

    if panel.draft().plugins.enabled(plugin_ids::SITE_PUBLISHING) {
        let publish_lens = Rc::clone(&lens);
        actions_row = actions_row.child(
            Button::new(tr("settings.export_action_publish"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |host: &mut S| {
                    publish_lens(host).requests_mut().export_command =
                        Some(ExportQuickAction::Publish);
                })
                .build(&kit)
                .key("settings-export-open-publish"),
        );
    }

    col()
        .key("settings-export-runtime-card")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule.alpha(0.55))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .flex_wrap()
                .child(Badge::new(badge_label).variant(badge_variant).build(&kit))
                .child(
                    text(status_text)
                        .key("settings-export-health-status")
                        .grow(1.0)
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(status_color)
                        .wrap_anywhere(),
                )
                .child(recheck_btn),
        )
        .child(actions_row)
}

fn pipeline_diagram(theme: WorkbenchTheme) -> El {
    let connector = |label_key: &'static str| -> El {
        row()
            .w_full()
            .min_w(0.0)
            .justify_center()
            .items_center()
            .gap(6.0)
            .flex_wrap()
            .child(text("↓").font(theme.caption_strong).color(theme.accent))
            .child(
                text(tr(label_key))
                    .min_w(0.0)
                    .font(theme.caption)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
    };

    let diagram_node = |title: String, desc: String, border_color: rune::Color| -> El {
        col()
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(8.0)
            .gap(3.0)
            .radius(6.0)
            .fill(theme.paper)
            .border(1.0, border_color)
            .child(
                text(title)
                    .w_full()
                    .min_w(0.0)
                    .font(theme.ui_strong)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .child(
                text(desc)
                    .w_full()
                    .min_w(0.0)
                    .font(theme.caption)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
    };

    let lane_card = |title_key: &'static str, desc_key: &'static str| -> El {
        col()
            .grow(1.0)
            .min_w(160.0)
            .px(10.0)
            .py(10.0)
            .gap(4.0)
            .radius(6.0)
            .fill(theme.paper)
            .border(1.0, theme.rule.alpha(0.65))
            .child(
                text(tr(title_key))
                    .w_full()
                    .min_w(0.0)
                    .font(theme.caption_strong)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .child(
                text(tr(desc_key))
                    .w_full()
                    .min_w(0.0)
                    .font(theme.caption)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
    };

    col()
        .key("settings-export-pipeline-diagram")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .radius(8.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule.alpha(0.55))
        .child(
            text(tr("settings.export_diagram_title"))
                .w_full()
                .min_w(0.0)
                .font(theme.label_sm)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(diagram_node(
            tr("settings.export_diagram_input_title"),
            tr("settings.export_diagram_input_desc"),
            theme.accent.alpha(0.45),
        ))
        .child(connector("settings.export_diagram_arrow_engine"))
        .child(diagram_node(
            tr("settings.export_diagram_engine_title"),
            tr("settings.export_diagram_engine_desc"),
            theme.rule.alpha(0.75),
        ))
        .child(connector("settings.export_diagram_arrow_outputs"))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .flex_wrap()
                .child(lane_card(
                    "settings.export_diagram_lane_doc_title",
                    "settings.export_diagram_lane_doc_desc",
                ))
                .child(lane_card(
                    "settings.export_diagram_lane_portable_title",
                    "settings.export_diagram_lane_portable_desc",
                ))
                .child(lane_card(
                    "settings.export_diagram_lane_site_title",
                    "settings.export_diagram_lane_site_desc",
                )),
        )
}

fn supported_formats_strip(theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let mut chips = row().w_full().min_w(0.0).gap(6.0).flex_wrap();
    for &fmt in ExportFormat::ALL {
        let label = format!(
            "{} (.{})",
            tr(&format_label_key(fmt)),
            fmt.default_extension()
        );
        chips = chips.child(Badge::new(label).variant(BadgeVariant::Subtle).build(&kit));
    }

    col()
        .key("settings-export-formats")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(tr("settings.export_formats_title"))
                .w_full()
                .min_w(0.0)
                .font(theme.label_sm)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(chips)
}

fn usage_guide_card(theme: WorkbenchTheme) -> El {
    let cli_line = |cmd: &'static str| -> El {
        text(cmd)
            .w_full()
            .min_w(0.0)
            .font(theme.mono_xs)
            .color(theme.ink)
            .wrap_anywhere()
    };

    col()
        .key("settings-export-usage-guide")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(tr("settings.export_guide_title"))
                .w_full()
                .min_w(0.0)
                .font(theme.label_sm)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(
            text(tr("settings.export_guide_ui_doc"))
                .w_full()
                .min_w(0.0)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(
            text(tr("settings.export_guide_ui_site"))
                .w_full()
                .min_w(0.0)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(10.0)
                .gap(4.0)
                .radius(6.0)
                .fill(theme.sunken)
                .border(1.0, theme.rule.alpha(0.45))
                .child(cli_line("pica export note.md --to pdf --output note.pdf"))
                .child(cli_line(
                    "pica export note.md --to markdown --portable --output-dir ./bundle",
                ))
                .child(cli_line("pica export-site ./site-out")),
        )
}
