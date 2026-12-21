use std::rc::Rc;

use pica_export::RuntimeStatus;
use pica_workbench::actions::rebindable_actions;
use rune::{El, ShortcutError, col, row, text};
use rune_kit::Keybind;
use rune_kit::headless::{ShortcutRecorder, ShortcutRejection};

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

    if let Some((target_id, chord, conflict_id)) = panel.pending_keybinding_conflict() {
        let confirm_lens = Rc::clone(&lens);
        let cancel_lens = Rc::clone(&lens);
        let label = chord.label(panel.keybindings().platform());
        let conflict_msg = tr_fmt!(
            "keybindings.conflict_action",
            chord => label,
            names => SettingsPanel::shortcut_title(conflict_id),
            target => SettingsPanel::shortcut_title(target_id);
            "Shortcut conflict"
        );
        let (_, warn_bg) = theme.callout_colors(crate::theme::CalloutFamily::Warning);
        block = block.child(
            row()
                .key("settings-keybinding-conflict-banner")
                .w_full()
                .px(10.0)
                .py(8.0)
                .fill(warn_bg)
                .border_sides([0.0, 0.0, 0.0, 2.0], theme.warning.alpha(0.65))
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

    let mut has_overrides = false;
    for action in rebindable_actions() {
        let title = tr(action.title_key);
        if !SettingsSection::matches_shortcut(panel, action, &title) {
            continue;
        }
        let action_id = action.id;
        let rec_state = panel.recorder_state(action_id);
        let rec_lens = Rc::clone(&lens);
        let change_lens = Rc::clone(&lens);
        // Keep Rune's native physical-key capture and localize its visible hints.
        let keys = rec_state.keycaps();
        let content = if keys.is_empty() {
            let hint = if rec_state.is_recording() {
                "keybindings.listening"
            } else {
                "keybindings.record"
            };
            text(tr(hint)).font(theme.detail).color(theme.muted)
        } else {
            Keybind::new(&keys).build(&kit)
        };
        let mut field = row()
            .w(176.0)
            .h(32.0)
            .px(8.0)
            .items_center()
            .radius(6.0)
            .fill(theme.sunken)
            .hover(theme.hover)
            .focus_ring(1.5, 1.0, theme.accent)
            .child(content.a11y_hidden());
        if rec_state.rejection().is_some() {
            field = field.outline(1.0, 0.0, theme.error);
        }
        let recorder = ShortcutRecorder::new(
            format!("settings-kb-rec-{action_id}"),
            &rec_state,
            field,
            move |host| rec_lens(host).recorder_state_mut(action_id),
        )
        .label(title.clone())
        .placeholders(tr("keybindings.record"), tr("keybindings.listening"))
        .recording_description(tr("settings.kb_hint"))
        .on_change(move |host, shortcut, tx| {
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
                    let result = panel.rebind_action(action_id, chord);
                    if panel.pending_keybinding_conflict().is_some() {
                        tx.scroll_into_view("settings-keybinding-conflict-banner");
                    }
                    result
                }
            }
        })
        .build();
        let mut control = col().w(176.0).gap(4.0).child(recorder);
        if let Some(rejection) = rec_state.rejection() {
            let copy = match rejection {
                ShortcutRejection::Error(ShortcutError::Conflict) => tr("keybindings.in_use"),
                ShortcutRejection::Error(ShortcutError::PermissionDenied) => {
                    tr("keybindings.save_failed")
                }
                ShortcutRejection::Error(_) => tr("keybindings.invalid"),
                ShortcutRejection::Message(message) => message.clone(),
            };
            control = control.child(ShortcutRecorder::<S>::error_alert(
                text(copy)
                    .font(theme.caption)
                    .color(theme.error)
                    .w_full()
                    .wrap_anywhere(),
            ));
        }

        let mut controls = row().items_center().gap(6.0);
        if panel.keybindings().has_override(action_id) {
            has_overrides = true;
            let reset = Rc::clone(&lens);
            controls = controls.child(small_button(
                format!("settings-kb-reset-{action_id}"),
                tr("settings.reset"),
                theme,
                move |host, _tx| reset(host).reset_action_binding(action_id),
            ));
        }
        controls = controls.child(control);
        // Keep the recorder column stationary when a binding is cleared.
        let clear = if panel.keybindings().chord(action_id).is_some() {
            let unbind = Rc::clone(&lens);
            let label = tr("settings.kb_clear");
            crate::ui_kit::icon_button(
                format!("settings-kb-unbind-{action_id}"),
                "×",
                format!("{label} · {title}"),
                28.0,
                theme,
                move |host| {
                    let _ = unbind(host).unbind_action(action_id);
                },
            )
            .help(label)
        } else {
            rune::el().w(28.0)
        };
        block = block.child(
            row()
                .key(format!("settings-kb-row-{action_id}"))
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
                .child(controls.child(clear)),
        );
    }

    if !has_overrides || !query.is_empty() {
        return block;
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
