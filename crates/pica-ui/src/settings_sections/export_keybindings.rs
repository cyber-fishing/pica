use std::rc::Rc;

use pica_export::RuntimeStatus;
use pica_workbench::actions::rebindable_actions;
use rune::{El, ShortcutError, col, row, text};
use rune_kit::ShortcutRecorder;

use crate::i18n::{tr, tr_fmt};
use crate::keybindings::rune_shortcut_to_chord;
use crate::settings::{ExportHealthState, PanelLens, SettingsPanel};
use crate::theme::WorkbenchTheme;

use super::{SettingsSection, section_block, small_button};

/// Builds the Export section (bundled Pandoc/Typst health check + last publish status).
pub(crate) fn export_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let (status_text, status_color) = match panel.export_health() {
        ExportHealthState::Unchecked => (tr("settings.export_runtime_unchecked"), theme.muted),
        ExportHealthState::Checking => (tr("settings.export_runtime_checking"), theme.info),
        ExportHealthState::Checked(RuntimeStatus::Ready(ready)) => (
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
    let recheck = small_button(
        "settings-export-recheck",
        tr("settings.export_recheck"),
        theme,
        move |host, _tx| {
            recheck_lens(host).start_export_health_check();
        },
    );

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
    .child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                text(status_text)
                    .key("settings-export-health-status")
                    .font(theme.detail)
                    .color(status_color)
                    .wrap_anywhere()
                    .grow(1.0),
            )
            .child(recheck),
    )
    .child(
        text(publish_note)
            .key("settings-export-last-publish")
            .font(theme.detail)
            .color(theme.muted)
            .wrap_anywhere(),
    )
}

/// Builds the Keybindings section using `rune_kit::ShortcutRecorder` for every
/// rebindable workbench action plus conflict confirmation and Reset All.
pub(crate) fn keybindings_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let kit = theme.kit();
    let query = panel.search_query().trim().to_ascii_lowercase();
    let mut block = section_block(
        tr("keybindings.section_title"),
        tr("settings.kb_hint"),
        theme,
    );

    if let Some((_action_id, chord, conflict_id)) = panel.pending_keybinding_conflict() {
        let confirm_lens = Rc::clone(&lens);
        let cancel_lens = Rc::clone(&lens);
        let label = chord.label(panel.keybindings().platform());
        let conflict_msg = tr_fmt!(
            "keybindings.conflict_action",
            chord => label,
            names => conflict_id;
            "Shortcut conflict"
        );
        block = block.child(
            row()
                .key("settings-keybinding-conflict-banner")
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(6.0)
                .fill(theme.raised)
                .outline(1.0, 0.0, theme.warning)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(conflict_msg)
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere()
                        .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(small_button(
                            "settings-keybinding-conflict-replace",
                            tr("keybindings.replace"),
                            theme,
                            move |host, _tx| {
                                confirm_lens(host).confirm_keybinding_conflict();
                            },
                        ))
                        .child(small_button(
                            "settings-keybinding-conflict-cancel",
                            tr("keybindings.cancel"),
                            theme,
                            move |host, _tx| {
                                cancel_lens(host).clear_keybinding_conflict();
                            },
                        )),
                ),
        );
    }

    for issue in panel.keybindings().file_issues() {
        block = block.child(
            text(format!("keybindings.toml: {issue:?}"))
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }

    for action in rebindable_actions() {
        let title = tr(action.title_key);
        if !query.is_empty()
            && !SettingsSection::Keybindings
                .keywords()
                .to_ascii_lowercase()
                .contains(&query)
            && !action.id.to_ascii_lowercase().contains(&query)
            && !title.to_ascii_lowercase().contains(&query)
        {
            continue;
        }
        let action_id = action.id;
        let rec_state = panel.recorder_state(action_id);
        let rec_lens = Rc::clone(&lens);
        let change_lens = Rc::clone(&lens);
        let recorder = ShortcutRecorder::new(
            format!("settings-kb-rec-{action_id}"),
            &rec_state,
            move |host| rec_lens(host).recorder_state_mut(action_id),
        )
        .label(title.clone())
        .width(176.0)
        .on_change(move |host, shortcut, _tx| {
            let panel = change_lens(host);
            let platform = panel.keybindings().platform();
            match shortcut {
                None => {
                    panel
                        .unbind_action(action_id)
                        .map_err(|_| ShortcutError::PermissionDenied)?;
                    Ok(())
                }
                Some(sc) => {
                    let Some(chord) = rune_shortcut_to_chord(sc, platform) else {
                        return Err(ShortcutError::Unsupported);
                    };
                    panel.rebind_action(action_id, chord)
                }
            }
        })
        .build(&kit);

        let reset_lens = Rc::clone(&lens);
        let reset_btn = small_button(
            format!("settings-kb-reset-{action_id}"),
            tr("settings.reset"),
            theme,
            move |host, _tx| {
                reset_lens(host).reset_action_binding(action_id);
            },
        );
        let unbind_lens = Rc::clone(&lens);
        let unbind_btn = small_button(
            format!("settings-kb-unbind-{action_id}"),
            tr("settings.kb_clear"),
            theme,
            move |host, _tx| {
                let _ = unbind_lens(host).unbind_action(action_id);
            },
        );

        block = block.child(
            row()
                .key(format!("settings-kb-row-{action_id}"))
                .help(action_id)
                .flex_wrap()
                .w_full()
                .py(4.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(title).font(theme.ui).color(theme.ink).wrap_anywhere()),
                )
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(recorder)
                        .children(
                            panel
                                .keybindings()
                                .label(action_id)
                                .is_some()
                                .then_some(unbind_btn),
                        )
                        .child(reset_btn),
                ),
        );
    }

    let reset_all_lens = Rc::clone(&lens);
    block.child(row().w_full().pt(6.0).child(small_button(
        "settings-kb-reset-all",
        tr("keybindings.reset_all"),
        theme,
        move |host, _tx| {
            reset_all_lens(host).reset_all_keybindings();
        },
    )))
}
