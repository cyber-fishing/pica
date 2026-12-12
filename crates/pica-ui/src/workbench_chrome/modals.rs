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
        .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.08 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.accent.alpha(0.30))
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
        let meta = crate::i18n::tr_fmt!("recovery.draft_metadata", updated => draft.updated_at_ms, base_bytes => draft.base.len, checksum => format!("{:016x}", draft.base.checksum), bytes => draft.content.len());
        let rel_cmp = rel.clone();
        let rel_res = rel.clone();
        let draft_dis = draft.clone();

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

    rows.child(draft_list)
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
    let current_root = state.workspace.root().to_path_buf();
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    for p in window.sub.session_persistence.pinned_workspaces() {
        if window.sub.cached_path_exists(p) && *p != current_root && !candidates.contains(p) {
            candidates.push(p.clone());
        }
    }
    for entry in window.sub.session_persistence.app_state.recent_workspaces() {
        if window.sub.cached_path_exists(&entry.path)
            && entry.path != current_root
            && !candidates.contains(&entry.path)
        {
            candidates.push(entry.path.clone());
        }
    }
    if let Some(sel) = &modal.target_workspace
        && !candidates.contains(sel)
    {
        candidates.insert(0, sel.clone());
    }

    let mut ws_list = col().w_full().gap(4.0);
    for (idx, path) in candidates.iter().take(6).enumerate() {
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
            button_base(format!("move-ws-choice-{idx}"), name.clone(), theme)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .items_center()
                .radius(6.0)
                .fill(if selected {
                    theme.accent.alpha(0.14)
                } else {
                    theme.raised
                })
                .on_press(wk.on_win(move |w| {
                    if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
                        m.target_workspace = Some(chosen.clone());
                        m.error = None;
                        m.blocking_issues.clear();
                    }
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
                ),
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
                            m.error = None;
                            m.blocking_issues.clear();
                        }
                    });
                }
            });
        })
        .build(&kit)
        .key("move-ws-browse");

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

    let mut card = col()
        .key("move-to-workspace-modal")
        .role("dialog")
        .label(tr("shell.move_modal_title"))
        .w_full()
        .max_w(480.0)
        .padding(22.0)
        .gap(14.0)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme.paper)
        .border(1.0, theme.rule.alpha(0.6))
        .shadow(
            10.0,
            28.0,
            Color::BLACK.alpha(if theme.dark { 0.42 } else { 0.16 }),
        )
        .on_press(|_s: &mut WorkbenchState, tx: &mut rune::Tx| {
            tx.live_only();
        })
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("shell.move_modal_title"))
                        .font(theme.heading_md)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(tr("shell.move_modal_subtitle"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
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
                        .child(browse_btn),
                )
                .child(ws_list),
        )
        .child(subfolder_field)
        .child(filename_field)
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

    let media_in_flight = window
        .active_document_id()
        .is_some_and(|doc_id| window.sub.media_import.has_pending_for(doc_id));
    if media_in_flight {
        card = card.child(crate::ui_kit::notice_banner(
            "move-ws-media-in-flight",
            tr("shell.move_modal_media_in_flight"),
            crate::ui_kit::Tone::Warning,
            theme,
        ));
    }

    if let Some(err) = &modal.error {
        card = card.child(
            text(err)
                .key("move-ws-error")
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }

    if !modal.blocking_issues.is_empty() {
        let mut issues_col = col()
            .key("move-ws-blocking-list")
            .w_full()
            .min_w(0.0)
            .max_h(120.0)
            .px(10.0)
            .py(8.0)
            .gap(4.0)
            .radius(6.0)
            .fill(theme.error.alpha(if theme.dark { 0.14 } else { 0.08 }))
            .border(1.0, theme.error.alpha(0.32))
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
        card = card.child(issues_col);
    }

    card = card.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .pt(4.0)
            .child(
                Button::new(tr("files.cancel"))
                    .variant(ButtonVariant::Ghost)
                    .on_press(wk.on_win(|w| w.sub.move_to_workspace_modal = None))
                    .build(&kit)
                    .key("move-ws-cancel"),
            )
            .child(
                Button::new(tr("shell.move_modal_confirm"))
                    .variant(ButtonVariant::Submit)
                    .on_press(wk.on_tx(crate::workbench_host::confirm_move_to_workspace))
                    .build(&kit)
                    .key("move-ws-confirm"),
            ),
    );

    col()
        .key("move-to-workspace-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .px(24.0)
        .fill(Color::BLACK.alpha(if theme.dark { 0.56 } else { 0.34 }))
        .on_press(wk.on_win(|w| w.sub.move_to_workspace_modal = None))
        .child(card)
}

/// Renders the calm, dismissible workspace banner when scattered images, audio,
/// or video are referenced outside `.pica-assets/`, offering one-click
/// consolidation into the unified media vault.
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
        .filter(|p| p.has_cleanup_work())
    else {
        return el().key("scattered-media-banner-empty");
    };

    let wk = WinKey::new(window_key);
    let kit = theme.kit();
    let running = window_view.window.sub.workspace_stats.is_collect_running();
    let progress = window_view.window.sub.workspace_stats.collect_progress();
    let summary = if plan.total_files == 0 && !plan.legacy_asset_dirs.is_empty() {
        let sample = plan
            .legacy_asset_dirs
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        crate::i18n::tr_fmt!("media_vault.scattered_banner_legacy_dirs", dirs => plan.legacy_asset_dirs.len(), sample => sample.clone())
    } else {
        crate::i18n::tr_fmt!("media_vault.scattered_banner_text", files => plan.total_files, size => crate::usage_stats::format_bytes(plan.total_bytes), notes => plan.affected_notes.len())
    };
    let collect_label = if running {
        tr("media_vault.collect_running")
    } else {
        tr("media_vault.scattered_banner_collect")
    };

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
                            Button::new(collect_label)
                                .variant(ButtonVariant::Submit)
                                .control_size(rune_kit::ControlSize::Small)
                                .disabled(running)
                                .on_press(wk.on_state(|s, k| {
                                    crate::workbench_host::start_media_collection(
                                        s,
                                        k,
                                        pica_workspace::CollectDisposition::TrashOriginals,
                                    );
                                }))
                                .build(&kit)
                                .key("scattered-media-collect-btn"),
                        )
                        .child(
                            Button::new(tr("media_vault.scattered_banner_details"))
                                .variant(ButtonVariant::Ghost)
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
