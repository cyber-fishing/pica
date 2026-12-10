//! Crash recovery banner, Move-to-Workspace modal, and scattered-media banner.

#[allow(unused_imports)]
use super::{dock_view::*, overlays::*, *};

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
        let meta = crate::i18n::text(
            "recovery.draft_metadata",
            &[
                ("updated".to_owned(), draft.updated_at_ms.to_string()),
                ("base_bytes".to_owned(), draft.base.len.to_string()),
                (
                    "checksum".to_owned(),
                    format!("{:016x}", draft.base.checksum),
                ),
                ("bytes".to_owned(), draft.content.len().to_string()),
            ],
            &format!("{} bytes", draft.content.len()),
        );
        let k_cmp = window_key.to_owned();
        let k_res = window_key.to_owned();
        let k_dis = window_key.to_owned();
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
                                .on_press(move |s: &mut WorkbenchState| {
                                    crate::workbench_host::compare_recovery_draft(
                                        s, &k_cmp, &rel_cmp,
                                    );
                                })
                                .build(&kit)
                                .key(format!("recovery-compare-{idx}")),
                        )
                        .child(
                            Button::new(tr("shell.restore"))
                                .variant(ButtonVariant::Submit)
                                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                    crate::workbench_host::restore_recovery_draft(
                                        s, &k_res, &rel_res, tx,
                                    );
                                })
                                .build(&kit)
                                .key(format!("recovery-restore-{idx}")),
                        )
                        .child(
                            Button::new(tr("shell.discard"))
                                .variant(ButtonVariant::Ghost)
                                .on_press(move |s: &mut WorkbenchState| {
                                    crate::workbench_host::request_discard_recovery_draft(
                                        s,
                                        &k_dis,
                                        draft_dis.clone(),
                                    );
                                })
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
        let k_sel = window_key.to_owned();
        let chosen = path.clone();
        ws_list = ws_list.child(
            row()
                .key(format!("move-ws-choice-{idx}"))
                .role("button")
                .label(name.clone())
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .items_center()
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.accent.alpha(0.14)
                } else {
                    theme.raised
                })
                .hover(theme.hover)
                .on_press(move |s: &mut WorkbenchState| {
                    if let Some(w) = s.windows.get_mut(&k_sel)
                        && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
                    {
                        m.target_workspace = Some(chosen.clone());
                        m.error = None;
                    }
                })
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
                                .font(TextStyle::new(11.0, 400.0).lh(14.0))
                                .color(theme.muted)
                                .truncate(),
                        ),
                ),
        );
    }

    let k_browse = window_key.to_owned();
    let browse_btn = Button::new(tr("shell.move_modal_choose_workspace"))
        .variant(ButtonVariant::Outline)
        .control_size(rune_kit::ControlSize::Small)
        .on_press_tx(move |_s: &mut WorkbenchState, tx| {
            let win = k_browse.clone();
            let options = rune::FileDialogOptions {
                title: tr("shell.move_modal_target_workspace"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(options, move |host: &mut WorkbenchState, res, _tx| {
                if let Ok(Some(folder)) = res
                    && let Some(w) = host.windows.get_mut(&win)
                    && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
                {
                    m.target_workspace = Some(folder);
                    m.error = None;
                }
            });
        })
        .build(&kit)
        .key("move-ws-browse");

    let k_sub_edit = window_key.to_owned();
    let subfolder_input = rune::text_input(&modal.subfolder, theme.ui)
        .key("move-ws-subfolder")
        .role("textbox")
        .label(tr("shell.move_modal_subfolder"))
        .placeholder(tr("shell.move_modal_subfolder_placeholder"), theme.muted)
        .single_line()
        .input_mode(rune::InputMode::Text)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(10.0)
        .py(6.0)
        .radius(6.0)
        .fill(theme.canvas)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |s: &mut WorkbenchState| {
            &mut s
                .windows
                .get_mut(&k_sub_edit)
                .unwrap_or_else(|| unreachable!("window exists"))
                .sub
                .move_to_workspace_modal
                .as_mut()
                .unwrap_or_else(|| unreachable!("modal exists"))
                .subfolder
        });

    let k_name_edit = window_key.to_owned();
    let k_name_submit = window_key.to_owned();
    let filename_input = rune::text_input(&modal.filename, theme.ui)
        .key("move-ws-filename")
        .role("textbox")
        .label(tr("shell.move_modal_filename"))
        .single_line()
        .input_mode(rune::InputMode::Text)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(10.0)
        .py(6.0)
        .radius(6.0)
        .fill(theme.canvas)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |s: &mut WorkbenchState| {
            &mut s
                .windows
                .get_mut(&k_name_edit)
                .unwrap_or_else(|| unreachable!("window exists"))
                .sub
                .move_to_workspace_modal
                .as_mut()
                .unwrap_or_else(|| unreachable!("modal exists"))
                .filename
        })
        .on_submit(move |s: &mut WorkbenchState, tx| {
            crate::workbench_host::confirm_move_to_workspace(s, &k_name_submit, tx);
        });

    let k_open_toggle = window_key.to_owned();
    let open_target = modal.open_target;
    let open_switch = crate::theme::pica_switch(
        open_target,
        tr("shell.move_modal_open_target"),
        false,
        false,
        theme,
        move |s: &mut WorkbenchState| {
            if let Some(w) = s.windows.get_mut(&k_open_toggle)
                && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
            {
                m.open_target = !m.open_target;
            }
        },
    )
    .key("move-ws-open-target");

    let k_cancel = window_key.to_owned();
    let k_confirm = window_key.to_owned();
    let k_backdrop = window_key.to_owned();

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
        .on_press_tx(|_s: &mut WorkbenchState, tx| {
            tx.live_only();
        })
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("shell.move_modal_title"))
                        .font(TextStyle::new(16.0, 620.0).lh(22.0))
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
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("shell.move_modal_subfolder"))
                        .font(theme.detail)
                        .color(theme.ink),
                )
                .child(subfolder_input),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("shell.move_modal_filename"))
                        .font(theme.detail)
                        .color(theme.ink),
                )
                .child(filename_input),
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

    if let Some(err) = &modal.error {
        card = card.child(
            text(err)
                .key("move-ws-error")
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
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
                    .on_press(move |s: &mut WorkbenchState| {
                        if let Some(w) = s.windows.get_mut(&k_cancel) {
                            w.sub.move_to_workspace_modal = None;
                        }
                    })
                    .build(&kit)
                    .key("move-ws-cancel"),
            )
            .child(
                Button::new(tr("shell.move_modal_confirm"))
                    .variant(ButtonVariant::Submit)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        crate::workbench_host::confirm_move_to_workspace(s, &k_confirm, tx);
                    })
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
        .on_press(move |s: &mut WorkbenchState| {
            if let Some(w) = s.windows.get_mut(&k_backdrop) {
                w.sub.move_to_workspace_modal = None;
            }
        })
        .child(card)
}

/// Renders the calm, dismissible workspace banner when scattered images, audio,
/// or video are referenced outside `.pica-assets/`, offering one-click
/// consolidation into the unified media vault (hidden inside Settings to keep
/// a single information point).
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
        crate::i18n::text(
            "media_vault.scattered_banner_legacy_dirs",
            &[
                ("dirs".to_owned(), plan.legacy_asset_dirs.len().to_string()),
                ("sample".to_owned(), sample.clone()),
            ],
            &format!(
                "{} leftover media folders ({sample}) can be cleaned up now that media is consolidated.",
                plan.legacy_asset_dirs.len(),
            ),
        )
    } else {
        crate::i18n::text(
            "media_vault.scattered_banner_text",
            &[
                ("files".to_owned(), plan.total_files.to_string()),
                (
                    "size".to_owned(),
                    crate::usage_stats::format_bytes(plan.total_bytes),
                ),
                ("notes".to_owned(), plan.affected_notes.len().to_string()),
            ],
            &format!(
                "{} scattered media files ({}) referenced in {} notes can be consolidated into .pica-assets/",
                plan.total_files,
                crate::usage_stats::format_bytes(plan.total_bytes),
                plan.affected_notes.len(),
            ),
        )
    };
    let collect_label = if running {
        tr("media_vault.collect_running")
    } else {
        tr("media_vault.scattered_banner_collect")
    };

    let k_collect = window_key.to_owned();
    let k_details = window_key.to_owned();
    let k_dismiss = window_key.to_owned();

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
                                .on_press(move |s: &mut WorkbenchState| {
                                    crate::workbench_host::start_media_collection(
                                        s,
                                        &k_collect,
                                        pica_workspace::CollectDisposition::TrashOriginals,
                                    );
                                })
                                .build(&kit)
                                .key("scattered-media-collect-btn"),
                        )
                        .child(
                            Button::new(tr("media_vault.scattered_banner_details"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                    crate::workbench_host::open_statistics_section(
                                        s, &k_details, tx,
                                    );
                                })
                                .build(&kit)
                                .key("scattered-media-details-btn"),
                        )
                        .child(
                            Button::new(tr("media_vault.scattered_banner_dismiss"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press(move |s: &mut WorkbenchState| {
                                    if let Some(w) = s.windows.get_mut(&k_dismiss) {
                                        w.sub.scattered_media_banner_dismissed = true;
                                    }
                                })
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
