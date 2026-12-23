//! Crash recovery banner, Move-to-Workspace modal, and scattered-media banner.

#[allow(unused_imports)]
use super::{dock_view::*, overlays::*, *};
use crate::state::WinKey;

/// Renders the workspace-top Crash Recovery banner listing any unreviewed drafts
/// preserved from an earlier session, with Compare, Restore, and Discard actions.
pub(crate) fn recovery_banner_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let drafts = window_view
        .window
        .sub
        .recovery
        .drafts_for_workspace(state.workspace.root());
    if drafts.is_empty() {
        return el().key("crash-recovery-banner-empty");
    }
    let wk = WinKey::new(window_key);
    let kit = theme.kit();
    let rows = col()
        .key("crash-recovery-banner")
        .role("region")
        .label(tr("status.notice_kind_recovery"))
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(crate::theme::mix_surface(theme.paper, theme.accent, 0.08))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(icon(&glyphs::INFO, 14.0).color(theme.accent))
                .child(
                    text(tr("shell.recovery_notice"))
                        .font(theme.detail)
                        .color(theme.ink),
                ),
        );

    let mut draft_list = col()
        .w_full()
        .min_w(0.0)
        .max_h(168.0)
        .gap(6.0)
        .scroll(rune::ScrollSpec::default());

    for (idx, draft) in drafts.into_iter().enumerate() {
        let rel = draft.path.as_str().to_owned();
        let updated = i64::try_from(draft.updated_at_ms)
            .ok()
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|at| {
                at.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| "—".to_owned());
        let meta = crate::i18n::tr_fmt!("recovery.draft_metadata",
            updated => updated, bytes => crate::usage_stats::format_bytes(draft.bytes as u64));
        let rel_cmp = rel.clone();
        let rel_res = rel.clone();
        let draft_dis = draft.path.clone();

        draft_list = draft_list.child(
            row()
                .key(format!("recovery-draft-row-{idx}"))
                .w_full()
                .gap(10.0)
                .items_center()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(rel).font(theme.ui).color(theme.ink).truncate())
                        .child(text(meta).font(theme.detail).color(theme.muted).truncate()),
                )
                .child(
                    row()
                        .shrink()
                        .gap(6.0)
                        .items_center()
                        .child(
                            Button::new(tr("save_state.compare_versions"))
                                .variant(ButtonVariant::Outline)
                                .on_press(wk.on_state(move |s, k| {
                                    crate::workbench_host::compare_recovery_draft(s, k, &rel_cmp);
                                }))
                                .build(&kit)
                                .key(format!("recovery-compare-{idx}")),
                        )
                        .child(
                            Button::new(tr("shell.restore"))
                                .variant(ButtonVariant::Submit)
                                .on_press(wk.on_tx(move |s, k, tx| {
                                    crate::workbench_host::restore_recovery_draft(
                                        s, k, &rel_res, tx,
                                    );
                                }))
                                .build(&kit)
                                .key(format!("recovery-restore-{idx}")),
                        )
                        .child(
                            Button::new(tr("shell.discard"))
                                .variant(ButtonVariant::Ghost)
                                .on_press(wk.on_state(move |s, k| {
                                    crate::workbench_host::request_discard_recovery_draft(
                                        s,
                                        k,
                                        draft_dis.clone(),
                                    );
                                }))
                                .build(&kit)
                                .key(format!("recovery-discard-{idx}")),
                        ),
                ),
        );
    }

    rows.child(rune_kit::ScrollBar::scroll_bar(draft_list, &kit))
}

pub(super) fn move_to_workspace_modal_view(
    state: &WorkbenchState,
    window: &crate::state::WindowState,
    modal: &crate::workbench_host::MoveToWorkspaceModal,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let wk = WinKey::new(window_key);
    let kit = theme.kit();
    let mut candidates = Vec::new();
    if modal.choosing_target {
        for path in modal
            .target_workspace
            .iter()
            .chain(window.sub.session_persistence.pinned_workspaces())
            .chain(
                window
                    .sub
                    .session_persistence
                    .app_state
                    .recent_workspaces()
                    .map(|e| &e.path),
            )
        {
            if window.sub.cached_path_exists(path)
                && path != state.workspace.root()
                && !candidates.contains(&path)
            {
                candidates.push(path);
            }
        }
    } else if let Some(selected) = modal.target_workspace.as_ref() {
        candidates.push(selected);
    }
    let height = window.sub.viewport_height;
    let compact = height < 560.0;
    let mut ws_list = col()
        .key("move-ws-targets")
        .w_full()
        .gap(4.0)
        .max_h((height - 194.0).clamp(130.0, 360.0))
        .scroll(rune::ScrollSpec::default());
    let choosing = modal.choosing_target;
    for (idx, path) in candidates.into_iter().enumerate() {
        let selected = modal.target_workspace.as_ref() == Some(path);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| path.display().to_string(), str::to_owned);
        let parent_str = path
            .parent()
            .map_or_else(String::new, |p| p.display().to_string());
        let chosen = path.clone();
        ws_list = ws_list.child(
            button_base(
                if choosing {
                    format!("move-ws-choice-{idx}")
                } else {
                    "move-ws-current".to_owned()
                },
                path.display().to_string(),
                theme,
            )
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(7.0)
            .gap(8.0)
            .items_center()
            .radius(5.0)
            .fill(if choosing && selected {
                theme.active_tab
            } else {
                Color::TRANSPARENT
            })
            .on_press(wk.on_tx(move |s, k, tx| {
                s.with_window_mut(k, |w| {
                    if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
                        m.choosing_target = !choosing;
                        if choosing {
                            if m.target_workspace.as_ref() != Some(&chosen) {
                                m.target_workspace = Some(chosen.clone());
                                m.error = None;
                                m.blocking_issues.clear();
                            }
                            tx.focus_when_shown("move-ws-current", false);
                        } else {
                            tx.focus_when_shown("move-ws-choice-0", false);
                        }
                    }
                });
            }))
            .child(icon(&glyphs::FOLDER, 14.0).color(if selected {
                theme.accent
            } else {
                theme.muted
            }))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(name).font(theme.detail).color(theme.ink).truncate())
                    .child(
                        text(parent_str)
                            .font(theme.caption)
                            .color(theme.muted)
                            .truncate(),
                    ),
            )
            .children(if choosing {
                selected.then(|| icon(&glyphs::CHECK, 14.0).color(theme.accent))
            } else {
                Some(icon(&glyphs::CHEVRON_DOWN, 14.0).color(theme.muted))
            }),
        );
    }

    let k_browse = wk.clone();
    let browse_btn = Button::new(tr("shell.move_modal_choose_workspace"))
        .variant(ButtonVariant::Outline)
        .control_size(rune_kit::ControlSize::Small)
        .on_press(move |_s: &mut WorkbenchState, tx: &mut rune::Tx| {
            let win = k_browse.clone();
            let options = rune::FileDialogOptions {
                title: tr("shell.move_modal_target_workspace"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(options, move |host: &mut WorkbenchState, res, _tx| {
                if let Ok(Some(folder)) = res {
                    host.with_window_mut(&win, |w| {
                        if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
                            m.target_workspace = Some(folder);
                            m.choosing_target = false;
                            m.error = None;
                            m.blocking_issues.clear();
                        }
                    });
                }
            });
        })
        .build(&kit)
        .key("move-ws-browse");

    let ws_list = rune_kit::ScrollBar::scroll_bar(ws_list, &kit);
    if choosing {
        let back = wk.on_tx(|s, k, tx| {
            s.with_window_mut(k, |w| {
                if let Some(m) = &mut w.sub.move_to_workspace_modal {
                    m.choosing_target = false;
                }
            });
            tx.focus_when_shown("move-ws-current", false);
        });
        let content = col()
            .w_full()
            .gap(12.0)
            .child(
                text(tr("shell.move_modal_target_workspace"))
                    .font(theme.heading_md)
                    .color(theme.ink),
            )
            .child(ws_list)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(browse_btn)
                    .child(
                        Button::new(tr("files.cancel"))
                            .variant(ButtonVariant::Ghost)
                            .on_press(back)
                            .build(&kit)
                            .key("move-ws-back"),
                    ),
            );
        return move_card(content, compact, &wk, theme);
    }
    let has_target = modal.target_workspace.is_some();
    let subfolder_field = labeled_input::<WorkbenchState>(
        "move-ws-subfolder",
        tr("shell.move_modal_subfolder"),
        &modal.subfolder,
        tr("shell.move_modal_subfolder_placeholder"),
        theme,
        wk.lens(|w| {
            &mut w
                .sub
                .move_to_workspace_modal
                .as_mut()
                .unwrap_or_else(|| unreachable!("modal exists"))
                .subfolder
        }),
        wk.on_tx(|s, k, _tx| {
            s.with_window_mut(k, |w| {
                if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
                    m.error = None;
                    m.blocking_issues.clear();
                }
            });
        }),
        |_, _| {},
    );

    let filename_field = labeled_input::<WorkbenchState>(
        "move-ws-filename",
        tr("shell.move_modal_filename"),
        &modal.filename,
        "",
        theme,
        wk.lens(|w| {
            &mut w
                .sub
                .move_to_workspace_modal
                .as_mut()
                .unwrap_or_else(|| unreachable!("modal exists"))
                .filename
        }),
        wk.on_tx(|s, k, _tx| {
            s.with_window_mut(k, |w| {
                if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
                    m.error = None;
                    m.blocking_issues.clear();
                }
            });
        }),
        wk.on_tx(crate::workbench_host::confirm_move_to_workspace),
    );

    let open_switch = crate::theme::pica_switch(
        modal.open_target,
        tr("shell.move_modal_open_target"),
        false,
        false,
        theme,
        wk.on_win(|w| {
            if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
                m.open_target = !m.open_target;
            }
        }),
    )
    .key("move-ws-open-target");

    let mut card = col().w_full().gap(if compact { 8.0 } else { 12.0 }).child(
        text(tr("shell.move_modal_title"))
            .font(theme.heading_md)
            .color(theme.ink)
            .wrap_anywhere(),
    );
    if !compact && modal.blocking_issues.is_empty() {
        card = card.child(
            text(tr("shell.move_modal_subtitle"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }
    let mut body = col()
        .key("move-ws-form")
        .w_full()
        .min_w(0.0)
        .gap(if compact { 8.0 } else { 12.0 })
        .pr(4.0)
        .scroll(rune::ScrollSpec::default())
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(tr("shell.move_modal_target_workspace"))
                                .font(theme.detail)
                                .color(theme.ink),
                        )
                        .children((!has_target).then_some(browse_btn)),
                )
                .children(has_target.then_some(ws_list)),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(subfolder_field.shrink_by(1.0))
                .child(filename_field.shrink_by(1.0)),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(
                    text(tr("shell.move_modal_open_target"))
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(open_switch),
        );

    let media_in_flight = state
        .windows
        .values()
        .any(|w| w.sub.media_import.has_pending_for(modal.document));
    let save_in_flight = state.workspace.is_saving(modal.document);
    let changed = window.active_document_id() != Some(modal.document);
    let busy = media_in_flight || save_in_flight;
    let hint = if changed {
        Some(("move-ws-changed", "shell.move_note_changed"))
    } else if media_in_flight {
        Some((
            "move-ws-media-in-flight",
            "shell.move_modal_media_in_flight",
        ))
    } else if save_in_flight {
        Some(("move-ws-save-in-flight", "shell.move_modal_save_in_flight"))
    } else if modal.target_workspace.is_none() {
        Some(("move-ws-choose", "shell.move_modal_no_workspace"))
    } else {
        None
    };
    // The actions and explanation must stay in view even with six recent
    // folders, long filenames or many missing references. Only the form scrolls.
    let issues = !modal.blocking_issues.is_empty();
    let msg_h = f32::from(u8::from(hint.is_some() || modal.error.is_some())) * 48.0;
    let issue_h = f32::from(u8::from(issues)) * if compact { 68.0 } else { 108.0 };
    let reserved = if compact { 128.0 } else { 210.0 } + msg_h + issue_h;
    body = rune_kit::ScrollBar::scroll_bar(body.max_h((height - reserved).max(92.0)), &kit);
    card = card.child(body);
    if let Some((key, label)) = hint {
        card = card.child(
            text(tr(label))
                .key(key)
                .w_full()
                .min_w(0.0)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    if hint.is_none()
        && let Some(err) = &modal.error
    {
        card = card.child(
            col()
                .key("move-ws-error")
                .w_full()
                .min_w(0.0)
                .max_h(36.0)
                .scroll(rune::ScrollSpec::default())
                .child(
                    text(err)
                        .font(theme.detail)
                        .color(theme.error)
                        .wrap_anywhere(),
                ),
        );
    }

    if issues {
        let (_, err_bg) = theme.callout_colors(crate::theme::CalloutFamily::Danger);
        let mut issues_col = col()
            .key("move-ws-blocking-list")
            .w_full()
            .min_w(0.0)
            .max_h(if compact { 60.0 } else { 96.0 })
            .px(10.0)
            .py(8.0)
            .gap(4.0)
            .fill(err_bg)
            .border_sides([0.0, 0.0, 0.0, 2.0], theme.error.alpha(0.65))
            .scroll(rune::ScrollSpec::default());
        for (idx, issue) in modal.blocking_issues.iter().enumerate() {
            issues_col = issues_col.child(
                text(format!("• {issue}"))
                    .key(format!("move-ws-blocking-item-{idx}"))
                    .font(theme.caption)
                    .color(theme.error)
                    .wrap_anywhere(),
            );
        }
        card = card.child(rune_kit::ScrollBar::scroll_bar(issues_col, &kit));
    }

    card = card.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .pt(4.0)
            .child(
                Button::new(tr(if issues {
                    "shell.move_back_note"
                } else {
                    "files.cancel"
                }))
                .variant(ButtonVariant::Ghost)
                .on_press(wk.on_tx(dismiss_move))
                .build(&kit)
                .key("move-ws-cancel"),
            )
            .child(
                Button::new(tr(if issues {
                    "shell.move_retry"
                } else {
                    "shell.move_modal_confirm"
                }))
                .disabled(busy || changed || modal.target_workspace.is_none())
                .variant(ButtonVariant::Submit)
                .on_press(wk.on_tx(crate::workbench_host::confirm_move_to_workspace))
                .build(&kit)
                .key("move-ws-confirm"),
            ),
    );

    move_card(card, compact, &wk, theme)
}

fn dismiss_move(s: &mut WorkbenchState, k: &str, tx: &mut rune::Tx) {
    s.with_window_mut(k, |w| {
        w.sub.move_to_workspace_modal = None;
        crate::window::shortcuts::restore_surface_focus(w, tx);
    });
}

fn move_card(content: El, compact: bool, wk: &WinKey, theme: WorkbenchTheme) -> El {
    let card = col()
        .key("move-to-workspace-modal")
        .role("dialog")
        .label(tr("shell.move_modal_title"))
        .w_full()
        .max_w(480.0)
        .padding(if compact { 14.0 } else { 18.0 })
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme.paper)
        .border(1.0, theme.rule.alpha(0.6))
        .shadow(
            10.0,
            28.0,
            Color::BLACK.alpha(if theme.dark { 0.42 } else { 0.16 }),
        )
        .on_press(|_s: &mut WorkbenchState, tx: &mut rune::Tx| tx.live_only())
        .child(content);
    col()
        .key("move-to-workspace-backdrop")
        .role("presentation")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .px(24.0)
        .fill(Color::BLACK.alpha(if theme.dark { 0.56 } else { 0.34 }))
        .modal(true, |_: &mut WorkbenchState| {})
        .on_press(wk.on_tx(dismiss_move))
        .child(card)
}

/// Renders the calm, dismissible workspace banner when scattered media are referenced outside `.pica-assets/`.
pub(crate) fn scattered_media_banner_view(
    window_view: &WindowView<'_>,
    window_key: &str,
    active_surface: &ActiveSurface,
    theme: WorkbenchTheme,
) -> El {
    if !window_view.window.sub.session_mode.is_workspace()
        || *active_surface == ActiveSurface::Settings
        || window_view.window.sub.scattered_media_banner_dismissed
    {
        return el().key("scattered-media-banner-empty");
    }
    let Some(plan) = window_view
        .window
        .sub
        .workspace_stats
        .latest()
        .and_then(|s| s.scattered_media.as_ref())
        .filter(|p| !p.is_empty())
    else {
        return el().key("scattered-media-banner-empty");
    };

    let wk = WinKey::new(window_key);
    let kit = theme.kit();
    let progress = window_view.window.sub.workspace_stats.collect_progress();
    let summary = crate::i18n::tr_fmt!("media_vault.scattered_banner_text", files => plan.total_files, size => crate::usage_stats::format_bytes(plan.total_bytes), notes => plan.affected_notes.len());

    let mut container = col()
        .key("scattered-media-banner")
        .role("region")
        .label(tr("media_vault.collect_title"))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(7.0)
        .gap(6.0)
        .fill(theme.sunken)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .items_center()
                .justify_between()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(icon(&glyphs::FILE_IMAGE, 14.0).color(theme.accent))
                        .child(
                            text(summary)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(theme.detail)
                                .color(theme.ink)
                                .wrap_anywhere(),
                        ),
                )
                .child(
                    row()
                        .shrink_by(0.0)
                        .gap(6.0)
                        .items_center()
                        .child(
                            Button::new(tr("media_vault.scattered_banner_details"))
                                .variant(ButtonVariant::Submit)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press(wk.on_tx(|s, k, tx| {
                                    crate::workbench_host::open_statistics_section(s, k, tx);
                                    s.with_window_mut(k, |w| {
                                        w.settings_panel.show_media_first = true
                                    });
                                }))
                                .build(&kit)
                                .key("scattered-media-details-btn"),
                        )
                        .child(
                            Button::new(tr("media_vault.scattered_banner_dismiss"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press(wk.on_win(|w| {
                                    w.sub.scattered_media_banner_dismissed = true;
                                }))
                                .build(&kit)
                                .key("scattered-media-dismiss-btn"),
                        ),
                ),
        );
    if let Some(p) = progress {
        container = container.child(crate::usage_stats::collect_progress_bar(p, theme));
    }
    container
}
