//! Inline review banner, syntax collision alerts, projection mode switcher, and frontmatter card.

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{canvas::*, popovers::*, semantic::*, virtualized::*};

pub(in crate::view) fn build_inline_review_bar(
    host: &WorkbenchState,
    window_key: &str,
    active_doc: DocumentId,
    theme: WorkbenchTheme,
) -> El {
    let summary = host
        .app
        .inline_review
        .summary(&host.workspace, Some(active_doc));
    let normalized_clients: Vec<String> = summary
        .clients
        .iter()
        .map(|raw| pica_workbench::review_engine::AgentAttribution::from_client(raw).display_name)
        .collect();
    let client_label = if normalized_clients.is_empty() {
        pica_workbench::review_engine::AgentAttribution::unknown().display_name
    } else if normalized_clients.len() == 1 {
        normalized_clients[0].clone()
    } else {
        format!(
            "{} +{}",
            normalized_clients[0],
            normalized_clients.len() - 1
        )
    };
    let summary_text = if summary.total_files <= 1 {
        crate::i18n::tr_fmt!("review.inline_summary_one_file", client => client_label, count => summary.total_hunks)
    } else {
        crate::i18n::tr_fmt!("review.inline_summary_multi_file", client => client_label, files => summary.total_files, count => summary.total_hunks)
    };

    let mut left = row()
        .min_w(0.0)
        .shrink()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            el().size(6.0, 6.0)
                .shrink_by(0.0)
                .radius(3.0)
                .fill(theme.accent),
        )
        .child(
            text(summary_text)
                .font(theme.label_sm)
                .color(theme.ink)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere(),
        );
    if let Some(doc_path) = host.workspace.document_path(active_doc) {
        let risk = pica_workbench::review_engine::classify_path(doc_path.as_str());
        match risk.level {
            pica_workbench::review_engine::RiskLevel::High => {
                left = left.child(crate::ui_kit::status_badge(
                    crate::i18n::tr("review.risk_high"),
                    crate::ui_kit::Tone::Danger,
                    theme,
                ));
            }
            pica_workbench::review_engine::RiskLevel::Medium => {
                left = left.child(crate::ui_kit::status_badge(
                    crate::i18n::tr("review.risk_medium"),
                    crate::ui_kit::Tone::Warning,
                    theme,
                ));
            }
            pica_workbench::review_engine::RiskLevel::Normal => {}
        }
    }
    if summary.total_files > 1 && summary.active_doc_hunks > 0 {
        let this_file =
            crate::i18n::tr_fmt!("review.inline_this_file", count => summary.active_doc_hunks);
        left = left.child(crate::ui_kit::status_badge(
            this_file,
            crate::ui_kit::Tone::Accent,
            theme,
        ));
    }

    let wk = WinKey::new(window_key);
    let active_mode = host.app.inline_review.view_mode();
    let mut mode_switcher = row()
        .key("agent-inline-mode-group")
        .role("radiogroup")
        .label("Diff view mode")
        .items_center()
        .padding(2.0)
        .gap(2.0)
        .radius(5.0)
        .fill(theme.canvas);
    for (mode, slug, label_key) in [
        (
            crate::agent_inline_review::InlineDiffViewMode::Inline,
            "inline",
            "review.inline_mode_inline",
        ),
        (
            crate::agent_inline_review::InlineDiffViewMode::Split,
            "split",
            "review.inline_mode_split",
        ),
        (
            crate::agent_inline_review::InlineDiffViewMode::Clean,
            "clean",
            "review.inline_mode_clean",
        ),
    ] {
        let selected = active_mode == mode;
        let label = crate::i18n::tr(label_key);
        mode_switcher = mode_switcher.child(
            row()
                .key(format!("agent-inline-mode-{slug}"))
                .role("radio")
                .label(label.clone())
                .checked(selected)
                .focusable(true)
                .preserve_focus_on_press(true)
                .h(20.0)
                .px(7.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.raised
                } else {
                    Color::TRANSPARENT
                })
                .hover(if selected { theme.raised } else { theme.hover })
                .on_press(wk.on_tx(move |s, k, tx| {
                    crate::workbench_host::inline_review_set_mode_and_center(s, k, mode, tx);
                }))
                .child(
                    text(label)
                        .font(if selected {
                            theme.caption_strong
                        } else {
                            theme.caption
                        })
                        .color(if selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    let mut actions = row()
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .child(mode_switcher)
        .child(
            crate::ui_kit::icon_button_tx(
                "agent-inline-prev",
                "↑",
                crate::i18n::tr("review.inline_prev"),
                22.0,
                theme,
                wk.on_tx(|s, k, tx| {
                    crate::workbench_host::inline_review_navigate(s, k, false, tx);
                }),
            )
            .preserve_focus_on_press(true)
            .fill(theme.hover),
        )
        .child(
            crate::ui_kit::icon_button_tx(
                "agent-inline-next",
                "↓",
                crate::i18n::tr("review.inline_next"),
                22.0,
                theme,
                wk.on_tx(|s, k, tx| {
                    crate::workbench_host::inline_review_navigate(s, k, true, tx);
                }),
            )
            .preserve_focus_on_press(true)
            .fill(theme.hover),
        );

    if summary.total_files > 1 && summary.active_doc_hunks > 0 {
        actions = actions.child(
            crate::ui_kit::action_chip_tx(
                "agent-inline-keep-file",
                crate::i18n::tr("review.inline_keep_file"),
                crate::ui_kit::Tone::Subtle,
                true,
                false,
                theme,
                move |s: &mut WorkbenchState, _tx| {
                    crate::workbench_host::inline_review_keep_file(s, active_doc);
                },
            )
            .preserve_focus_on_press(true),
        );
    }

    actions = actions
        .child(
            crate::ui_kit::action_chip_tx(
                "agent-inline-revert-all",
                crate::i18n::tr("review.inline_revert_all"),
                crate::ui_kit::Tone::Danger,
                false,
                false,
                theme,
                move |s: &mut WorkbenchState, _tx| {
                    let _ = crate::workbench_host::inline_review_revert_all(s);
                },
            )
            .preserve_focus_on_press(true),
        )
        .child(
            crate::ui_kit::action_chip_tx(
                "agent-inline-keep-all",
                crate::i18n::tr("review.inline_keep_all"),
                crate::ui_kit::Tone::Primary,
                true,
                false,
                theme,
                move |s: &mut WorkbenchState, _tx| {
                    crate::workbench_host::inline_review_keep_all(s);
                },
            )
            .h(22.0)
            .preserve_focus_on_press(true),
        );

    row()
        .key("agent-inline-review-bar")
        .role("region")
        .label("Agent changes review")
        .preserve_focus_on_press(true)
        .w_full()
        .min_h(36.0)
        .px(16.0)
        .py(6.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .fill(theme.accent.alpha(if theme.dark { 0.09 } else { 0.06 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.accent.alpha(0.24))
        .child(left)
        .child(actions)
}

pub(super) fn build_collision_alert_banner(
    collision: &pica_workbench::review_engine::CollisionAlertSummary,
    theme: WorkbenchTheme,
) -> El {
    let banner = if crate::i18n::current_locale() == crate::i18n::SIMPLIFIED_CHINESE {
        collision.banner_zh.clone()
    } else {
        collision.banner_en.clone()
    };
    let tone = if collision.has_peer_write {
        theme.error
    } else {
        theme.warning
    };
    row()
        .key("agent-collision-banner")
        .role("status")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .fill(tone.alpha(if theme.dark { 0.16 } else { 0.10 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], tone.alpha(0.32))
        .child(
            rune::icon(&rune_kit::glyphs::WARNING, 13.0)
                .shrink_by(0.0)
                .color(tone)
                .a11y_hidden(),
        )
        .child(
            text(banner)
                .grow(1.0)
                .min_w(0.0)
                .font(theme.detail)
                .color(tone)
                .wrap_anywhere(),
        )
}

pub(crate) fn projection_control(
    window_key: &str,
    pane_slot: Option<crate::dock::PaneSlotId>,
    key_prefix: &str,
    projection: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    row()
        .key(format!("{key_prefix}projection-control"))
        .preserve_focus_on_press(true)
        .role("group")
        .label("Document projection")
        .padding(2.0)
        .gap(2.0)
        .radius(6.5)
        .fill(theme.canvas)
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-raw"),
            crate::i18n::tr("settings.markdown_view_source"),
            ProjectionPolicy::RawSource,
            projection,
            theme,
        ))
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-live"),
            crate::i18n::tr("settings.markdown_view_live"),
            ProjectionPolicy::LiveWysiwyg,
            projection,
            theme,
        ))
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-reading"),
            crate::i18n::tr("settings.markdown_view_reading"),
            ProjectionPolicy::Reading,
            projection,
            theme,
        ))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn projection_button(
    window_key: &str,
    pane_slot: Option<crate::dock::PaneSlotId>,
    key: String,
    label: String,
    policy: ProjectionPolicy,
    current: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    let active = policy == current;
    let is_reading = policy.is_read_only();
    let wk = WinKey::new(window_key);
    let mut btn = crate::ui_kit::button_base(
        key,
        if active {
            format!("{label}, selected")
        } else {
            format!("Show {label}")
        },
        theme,
    )
    .checked(active)
    .preserve_focus_on_press(true)
    .h(22.0)
    .px(if is_reading { 7.5 } else { 8.0 })
    .gap(3.5)
    .center()
    .radius(5.0)
    .fill(if active {
        if is_reading {
            theme.accent.alpha(if theme.dark { 0.18 } else { 0.12 })
        } else {
            theme.raised
        }
    } else {
        Color::TRANSPARENT
    })
    .hover(if active {
        if is_reading {
            theme.accent.alpha(if theme.dark { 0.22 } else { 0.16 })
        } else {
            theme.raised
        }
    } else {
        theme.hover
    })
    .on_press(wk.on_tx(move |state, wkey, tx| {
        let key = WorkbenchState::event_key(tx).to_owned();
        if let Some(slot) = pane_slot
            && let Some(w) = state.windows.get_mut(wkey)
            && w.sub.dock.active_pane != slot
        {
            w.sub.dock.active_pane = slot;
            crate::workbench_host::sync_active_surface_from_dock(w);
        }
        state.route(&key, |state| {
            state.set_projection(policy);
        });
        crate::workbench_host::mark_session_dirty(state, &key);
    }));
    if is_reading {
        btn = btn.child(
            rune::icon(&rune_kit::glyphs::EYE, 11.5)
                .color(if active { theme.accent } else { theme.muted })
                .a11y_hidden(),
        );
    }
    btn = btn.child(
        text(label)
            .font(if active { theme.label_sm } else { theme.detail })
            .color(if active {
                if is_reading { theme.accent } else { theme.ink }
            } else {
                theme.muted
            })
            .a11y_hidden(),
    );
    if active {
        btn = btn.box_shadow(Shadow {
            x: 0.0,
            y: 1.0,
            blur: 2.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if theme.dark { 0.28 } else { 0.08 }),
            inset: false,
        });
    }
    btn
}

pub(in crate::view) fn build_frontmatter_card(
    document: &pica_editor::DocumentSession,
    theme: WorkbenchTheme,
) -> Option<El> {
    frontmatter_island_view::<WorkbenchState>(
        document,
        theme,
        move |s, draft, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            s.route(&k, |w| {
                if w.is_read_only() {
                    return;
                }
                if let Some(doc_id) = w.active_document()
                    && let Some(pane_id) = w.window.active_pane_id(doc_id)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                {
                    match set_frontmatter_draft(doc, Some(pane_id), draft) {
                        Ok(true) => w.note_document_mutated(doc_id),
                        Ok(false) => {}
                        Err(err) => {
                            let msg = err.user_message();
                            w.window.status = Some(msg.clone());
                            w.window.sub.toasts.push_error(msg, clock, Some(tx));
                        }
                    }
                }
            });
        },
        move |s, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
            });
            tx.focus(EDITOR_KEY, false);
        },
    )
}
