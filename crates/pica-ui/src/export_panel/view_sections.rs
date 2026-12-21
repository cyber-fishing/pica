use std::path::Path;
use std::rc::Rc;

use pica_export::{ExportFormat, ExportTheme, RuntimeStatus};
use pica_workbench::export_model::{ExportRun, Failure, RuntimeCheck, format_label_key};
use rune::{El, FileDialogOptions, InputMode, Tx, col, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Progress, SegmentedControl,
    Select, SelectAppearance, SelectOption,
};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::single_line_input;

use super::messages::{
    check_message, failure_message, needs_repair_hint, stage_message, success_message,
};
use super::state::{ExportPanel, PendingOverwrite};
use super::view::{ExportPanelActions, card_box, detail_wrap, labelled};
use super::{
    EXPORT_CANCEL_BUTTON_KEY, EXPORT_OUTPUT_INPUT_KEY, EXPORT_OVERWRITE_CONFIRM_KEY,
    EXPORT_RECHECK_BUTTON_KEY, EXPORT_REVEAL_BUTTON_KEY, EXPORT_SETTINGS_BUTTON_KEY,
    EXPORT_START_BUTTON_KEY,
};

pub(super) fn runtime_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
) -> El {
    let status_text = check_message(panel.check());
    let (badge_label, badge_variant) = match panel.check() {
        RuntimeCheck::Checking => (i18n::tr("export.runtime_checking"), BadgeVariant::Subtle),
        RuntimeCheck::Done(RuntimeStatus::Ready(_)) => ("OK".to_owned(), BadgeVariant::Success),
        RuntimeCheck::Done(_) => (i18n::tr("export.runtime_blocked"), BadgeVariant::Danger),
    };
    let broken = needs_repair_hint(panel.check());
    let (_, err_bg) = theme.callout_colors(crate::theme::CalloutFamily::Danger);
    let mut box_el = card_box(
        "export-runtime-status",
        if broken { err_bg } else { theme.sunken },
        broken.then_some(theme.error.alpha(0.65)),
        theme,
    )
    .child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(Badge::new(badge_label).variant(badge_variant).build(kit)),
    )
    .child(
        text(status_text)
            .font(theme.detail)
            .color(if broken { theme.error } else { theme.muted })
            .wrap_in_box(),
    );
    if broken {
        let open_settings = Rc::clone(&actions.open_settings);
        box_el = box_el
            .child(detail_wrap(
                i18n::tr("export.runtime_repair_hint"),
                theme.muted,
                theme,
            ))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("export.runtime_settings"))
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut S, tx: &mut Tx| open_settings(state, tx))
                            .build(kit)
                            .key(EXPORT_SETTINGS_BUTTON_KEY),
                    )
                    .child(
                        Button::new(i18n::tr("export.recheck"))
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut S| lens(state).recheck())
                            .build(kit)
                            .key(EXPORT_RECHECK_BUTTON_KEY),
                    ),
            );
    }
    box_el
}

pub(super) fn format_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    layer: &mut Vec<El>,
) -> El {
    let options: Vec<SelectOption> = ExportFormat::ALL
        .iter()
        .copied()
        .map(|format| SelectOption::new(format.name(), i18n::tr(&format_label_key(format))))
        .collect();
    let state_lens = lens.clone();
    let picker = Select::options("export-format", options)
        .appearance(SelectAppearance::Field)
        .fill()
        .match_trigger_width()
        .label(i18n::tr("export.format"))
        .current(Some(panel.format().name()))
        .open_state(&panel.format_picker, move |state: &mut S| {
            &mut state_lens(state).format_picker
        })
        .on_choose(move |state: &mut S, id: &str, _tx| {
            if let Some(format) = ExportFormat::from_name(id) {
                lens(state).set_format(format);
            }
        })
        .build(kit, layer);
    labelled(theme, i18n::tr("export.format"), picker)
}

pub(super) fn output_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> El {
    let edit_lens = lens.clone();
    let change_lens = lens.clone();
    let is_portable = panel.is_portable();
    let format = panel.format();
    let current_output = panel.output().to_path_buf();
    let label_key = if is_portable {
        "export.output_directory"
    } else {
        "export.output"
    };

    let path_field = single_line_input(
        EXPORT_OUTPUT_INPUT_KEY,
        &panel.output_edit,
        InputMode::Text,
        i18n::tr(label_key),
        false,
        theme,
        move |state: &mut S| &mut edit_lens(state).output_edit,
    )
    .label(i18n::tr(label_key))
    .grow(1.0)
    .shrink()
    .min_w(0.0)
    .on_input_change(move |state: &mut S, _| change_lens(state).sync_output_from_edit());

    let choose_btn = Button::new(i18n::tr("export.choose"))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press(move |_state: &mut S, tx: &mut Tx| {
            let directory = current_output
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(Path::to_path_buf);
            let mut opts = FileDialogOptions {
                title: i18n::tr(label_key),
                directory,
                file_name: (!is_portable)
                    .then(|| current_output.file_name())
                    .flatten()
                    .map(|name| name.to_string_lossy().into_owned()),
                ..FileDialogOptions::default()
            };
            let apply = lens.clone();
            if is_portable {
                tx.open_folder(opts, move |state: &mut S, result, _| {
                    if let Ok(Some(path)) = result {
                        apply(state).set_output(&path);
                    }
                });
            } else {
                opts = opts.filter(
                    i18n::tr(&format_label_key(format)),
                    &[format.default_extension()],
                );
                tx.save_file(opts, move |state: &mut S, result, _| {
                    if let Ok(Some(path)) = result {
                        apply(state).set_output(&path);
                    }
                });
            }
        })
        .build(kit)
        .key("export-choose");

    labelled(
        theme,
        i18n::tr(label_key),
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(path_field)
            .child(choose_btn),
    )
}

pub(super) fn theme_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> El {
    let labels = [
        i18n::tr("export.theme_light"),
        i18n::tr("export.theme_dark"),
    ];
    let selected = usize::from(panel.options.theme == ExportTheme::Dark);
    let control = SegmentedControl::new(&labels, Some(selected))
        .label(i18n::tr("export.theme"))
        .width(None)
        .on_pick(move |state: &mut S, index: usize, _| {
            let next = if index == 1 {
                ExportTheme::Dark
            } else {
                ExportTheme::Light
            };
            lens(state).set_theme(next);
        })
        .build(kit)
        .key("export-theme");
    labelled(theme, i18n::tr("export.theme"), control)
}

pub(super) fn option_sections<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    _kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> Vec<El> {
    let controls = panel.controls();
    let mut sections = Vec::new();
    let switch_row = |label: String, switch_el: El, disabled: bool| {
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                text(label)
                    .font(theme.detail)
                    .color(if disabled { theme.muted } else { theme.ink })
                    .wrap_in_row(),
            )
            .child(switch_el)
    };
    if controls.standalone {
        let next = !panel.options.standalone;
        let standalone_lens = lens.clone();
        let label = i18n::tr("export.standalone");
        sections.push(switch_row(
            label.clone(),
            crate::theme::pica_switch(
                panel.options.standalone,
                label,
                false,
                false,
                theme,
                move |state: &mut S| standalone_lens(state).set_standalone(next),
            )
            .key("export-standalone"),
            false,
        ));
    }
    if controls.portable {
        let next = !panel.is_portable();
        let portable_lens = lens.clone();
        let label = i18n::tr("export.portable");
        let mut portable_col = col().w_full().gap(4.0).child(switch_row(
            label.clone(),
            crate::theme::pica_switch(
                panel.is_portable(),
                label,
                false,
                false,
                theme,
                move |state: &mut S| portable_lens(state).set_portable(next),
            )
            .key("export-portable"),
            false,
        ));
        if panel.is_portable() {
            portable_col = portable_col.child(detail_wrap(
                i18n::tr("export.portable_hint"),
                theme.muted,
                theme,
            ));
            if panel.options.format == ExportFormat::Markdown {
                let assets_lens = lens.clone();
                let split_lens = lens.clone();
                let split_label = i18n::tr("media_vault.export_split_by_kind");
                let next_split = !panel.split_media_by_kind;
                portable_col = portable_col
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .pt(4.0)
                            .child(
                                text(i18n::tr("media_vault.export_assets_dir"))
                                    .font(theme.label_sm)
                                    .color(theme.ink),
                            )
                            .child(
                                single_line_input(
                                    "export-assets-dir-input",
                                    &panel.assets_dir_edit,
                                    InputMode::Text,
                                    "",
                                    false,
                                    theme,
                                    move |state: &mut S| &mut assets_lens(state).assets_dir_edit,
                                )
                                .label(i18n::tr("media_vault.export_assets_dir")),
                            )
                            .child(detail_wrap(
                                i18n::tr("media_vault.export_assets_dir_hint"),
                                theme.muted,
                                theme,
                            )),
                    )
                    .child(switch_row(
                        split_label.clone(),
                        crate::theme::pica_switch(
                            panel.split_media_by_kind,
                            split_label,
                            false,
                            false,
                            theme,
                            move |state: &mut S| {
                                split_lens(state).split_media_by_kind = next_split;
                            },
                        )
                        .key("export-split-media-by-kind"),
                        false,
                    ));
            }
        }
        sections.push(portable_col);
    }
    if controls.embed_resources {
        let next = !panel.options.embed_resources;
        let disabled = !panel.options.effective_standalone() || panel.is_portable();
        let label = i18n::tr("export.embed");
        sections.push(switch_row(
            label.clone(),
            crate::theme::pica_switch(
                panel.options.effective_embed(),
                label,
                false,
                disabled,
                theme,
                move |state: &mut S| lens(state).set_embed_resources(next),
            )
            .key("export-embed"),
            disabled,
        ));
    }
    sections
}

pub(super) fn overwrite_banner<S: 'static>(
    pending: &PendingOverwrite,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
) -> El {
    let name = pending
        .output
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let message = i18n::tr_fmt!("export.overwrite_message", name => name);
    let confirm = Rc::clone(&actions.confirm_overwrite);
    let (_, warn_bg) = theme.callout_colors(crate::theme::CalloutFamily::Warning);
    card_box(
        "export-overwrite-banner",
        warn_bg,
        Some(theme.warning.alpha(0.65)),
        theme,
    )
    .child(
        text(i18n::tr("export.overwrite_title"))
            .font(theme.ui)
            .color(theme.ink),
    )
    .child(detail_wrap(message, theme.muted, theme))
    .child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new(i18n::tr("files.cancel"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut S| lens(state).cancel_overwrite())
                    .build(kit)
                    .key("export-overwrite-cancel"),
            )
            .child(
                Button::new(i18n::tr("export.overwrite_confirm"))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut S, tx: &mut Tx| confirm(state, tx))
                    .build(kit)
                    .key(EXPORT_OVERWRITE_CONFIRM_KEY),
            ),
    )
}

pub(super) fn run_status_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> Option<El> {
    match panel.run() {
        ExportRun::Idle => None,
        ExportRun::Running {
            name,
            revision,
            stage,
        } => Some(
            card_box("export-progress", theme.sunken, None, theme)
                .child(Progress::new(None).label(stage_message(*stage)).build(kit))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(format!("{name} · r{}", revision.get()))
                                .font(theme.detail)
                                .color(theme.muted)
                                .truncate()
                                .grow(1.0)
                                .shrink(),
                        )
                        .child(
                            Button::new(i18n::tr("files.cancel"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .on_press(move |state: &mut S| lens(state).cancel_export())
                                .build(kit)
                                .key(EXPORT_CANCEL_BUTTON_KEY),
                        ),
                ),
        ),
        ExportRun::Succeeded(report) => {
            let reveal_path = report.output.clone();
            Some(
                card_box("export-succeeded", theme.sunken, None, theme)
                    .child(detail_wrap(success_message(report), theme.ink, theme))
                    .child(
                        row().w_full().justify_end().child(
                            Button::new(i18n::tr("export.reveal"))
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |_state: &mut S, tx: &mut Tx| {
                                    let _ = tx.reveal_path(&reveal_path);
                                })
                                .build(kit)
                                .key(EXPORT_REVEAL_BUTTON_KEY),
                        ),
                    ),
            )
        }
        ExportRun::Rejected(failure) | ExportRun::Failed(failure) => {
            let cancelled = matches!(failure, Failure::Cancelled);
            let tint = if cancelled { theme.muted } else { theme.error };
            let bg = if cancelled {
                theme.sunken
            } else {
                theme.callout_colors(crate::theme::CalloutFamily::Danger).1
            };
            Some(
                card_box(
                    "export-failure",
                    bg,
                    (!cancelled).then_some(theme.error.alpha(0.65)),
                    theme,
                )
                .child(detail_wrap(failure_message(failure), tint, theme)),
            )
        }
    }
}

pub(super) fn footer_section<S: 'static>(
    panel: &ExportPanel,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
) -> El {
    let mut footer = row()
        .key("export-footer")
        .w_full()
        .items_center()
        .justify_end()
        .gap(8.0);
    if panel.is_running() {
        footer = footer.child(
            Button::new(i18n::tr("files.cancel"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(move |state: &mut S| lens(state).cancel_export())
                .build(kit)
                .key("export-footer-cancel"),
        );
    }
    let start = Rc::clone(&actions.start);
    footer.child(
        Button::new(i18n::tr("export.export"))
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .disabled(panel.blocker().is_some() || panel.pending_overwrite().is_some())
            .on_press(move |state: &mut S, tx: &mut Tx| start(state, tx))
            .build(kit)
            .key(EXPORT_START_BUTTON_KEY),
    )
}
