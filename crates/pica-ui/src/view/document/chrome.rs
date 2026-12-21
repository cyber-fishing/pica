//! Inline review banner, syntax collision alerts, projection mode switcher, and frontmatter card.

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{canvas::*, popovers::*, semantic::*, virtualized::*};

/// Returns `true` when the active document pane should display the single
/// unified in-editor Agent Review Bar (covering merged inline hunks, multi-agent
/// merge conflicts, open CoW branches, and staged structural proposals).
#[must_use]
pub(in crate::view) fn should_show_unified_review_bar(host: &WorkbenchState) -> bool {
    host.app.inline_review.has_any_pending()
        || host.workspace.mcp().cow_branch_count() > 0
        || host.workspace.mcp().proposals().next().is_some()
}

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
    let cow_branches = host.workspace.mcp().cow_branch_count();
    let pending_proposals = host.workspace.mcp().proposals().count();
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
    let summary_text = if summary.total_hunks > 0 {
        if summary.total_files <= 1 {
            crate::i18n::tr_fmt!("review.inline_summary_one_file", client => client_label, count => summary.total_hunks)
        } else {
            crate::i18n::tr_fmt!("review.inline_summary_multi_file", client => client_label, files => summary.total_files, count => summary.total_hunks)
        }
    } else if summary.total_conflicts > 0 {
        crate::i18n::tr_fmt!("review.conflicts_badge", count => summary.total_conflicts)
    } else if cow_branches > 0 {
        crate::i18n::tr_fmt!("review.cow_branches_badge", count => cow_branches)
    } else {
        crate::i18n::tr_fmt!("review.proposals_inline_badge", count => pending_proposals)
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
    if summary.total_conflicts > 0 && summary.total_hunks > 0 {
        left = left.child(crate::ui_kit::status_badge(
            crate::i18n::tr_fmt!("review.conflicts_badge", count => summary.total_conflicts),
            crate::ui_kit::Tone::Warning,
            theme,
        ));
    }
    if cow_branches > 0 && summary.total_hunks > 0 {
        left = left.child(crate::ui_kit::status_badge(
            crate::i18n::tr_fmt!("review.cow_branches_badge", count => cow_branches),
            crate::ui_kit::Tone::Accent,
            theme,
        ));
    }
    if pending_proposals > 0
        && (summary.total_hunks > 0 || cow_branches > 0 || summary.total_conflicts > 0)
    {
        left = left.child(crate::ui_kit::status_badge(
            crate::i18n::tr_fmt!("review.proposals_inline_badge", count => pending_proposals),
            crate::ui_kit::Tone::Subtle,
            theme,
        ));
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

    if summary.total_conflicts > 0 && summary.total_hunks > 0 {
        left = left.child(crate::ui_kit::status_badge(
            crate::i18n::tr_fmt!("review.conflicts_badge", count => summary.total_conflicts),
            crate::ui_kit::Tone::Warning,
            theme,
        ));
    }
    if cow_branches > 0 && summary.total_hunks > 0 {
        left = left.child(crate::ui_kit::status_badge(
            crate::i18n::tr_fmt!("review.cow_branches_badge", count => cow_branches),
            crate::ui_kit::Tone::Accent,
            theme,
        ));
    }
    if pending_proposals > 0
        && (summary.total_hunks > 0 || cow_branches > 0 || summary.total_conflicts > 0)
    {
        left = left.child(crate::ui_kit::status_badge(
            crate::i18n::tr_fmt!("review.proposals_inline_badge", count => pending_proposals),
            crate::ui_kit::Tone::Subtle,
            theme,
        ));
    }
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

    actions = append_unified_cow_and_proposal_actions(
        actions,
        &wk,
        cow_branches,
        pending_proposals,
        theme,
    );
    if summary.total_hunks > 0 {
        actions = actions
            .child(
                crate::ui_kit::action_chip_tx(
                    "agent-inline-revert-all",
                    crate::i18n::tr("review.inline_revert_all"),
                    crate::ui_kit::Tone::Danger,
                    false,
                    false,
                    theme,
                    |s: &mut WorkbenchState, _| {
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
                    |s: &mut WorkbenchState, _| {
                        crate::workbench_host::inline_review_keep_all(s);
                    },
                )
                .h(22.0)
                .preserve_focus_on_press(true),
            );
    }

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
    window_key: &str,
    doc_path: &str,
    fingerprint: &str,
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
    let kit = theme.kit();
    let wk = window_key.to_owned();
    let path_owned = doc_path.to_owned();
    let fp_owned = fingerprint.to_owned();
    let dismiss_label = crate::i18n::tr("status.notice_dismiss");
    let close_btn = rune_kit::IconButton::new(&rune_kit::glyphs::CLOSE)
        .variant(rune_kit::IconButtonVariant::Ghost)
        .control_size(rune_kit::ControlSize::Small)
        .label(dismiss_label)
        .on_press(move |s: &mut WorkbenchState| {
            if let Some(w) = s.windows.get_mut(wk.as_str()) {
                w.sub.collision_ui.dismiss(&path_owned, fp_owned.clone());
            }
        })
        .build(&kit)
        .key("agent-collision-dismiss")
        .shrink_by(0.0);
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
        .child(close_btn)
}

pub(crate) fn projection_control(
    window_key: &str,
    view: &crate::state::WindowView<'_>,
    target: (DocumentId, Option<crate::dock::PaneSlotId>),
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> (ProjectionPolicy, El) {
    use rune_kit::{Menu, MenuItem, Placement, glyphs};
    let (doc_id, pane_slot) = target;
    let open = view.window.sub.projection_menu == Some(target);
    let key_prefix = view.window.pane_key_prefix(pane_slot);
    let projection = view
        .document_and_pane_in_slot(pane_slot, doc_id)
        .map(|(_, pane, _)| pane.projection())
        .or_else(|| view.projection())
        .unwrap_or(ProjectionPolicy::RawSource);
    let wk = WinKey::new(window_key);
    let choices = [
        (
            ProjectionPolicy::LiveWysiwyg,
            "live",
            "settings.markdown_view_live",
            "settings.live_hint",
        ),
        (
            ProjectionPolicy::RawSource,
            "raw",
            "settings.markdown_view_source",
            "settings.source_hint",
        ),
        (
            ProjectionPolicy::Reading,
            "reading",
            "settings.markdown_view_reading",
            "settings.reading_hint",
        ),
    ];
    let current = choices
        .iter()
        .find(|c| c.0 == projection)
        .unwrap_or(&choices[0]);
    let label = crate::i18n::tr(current.2);
    let trigger = crate::ui_kit::button_base(
        format!("{key_prefix}projection-control"),
        crate::i18n::tr_fmt!("settings.current_view", mode => label.clone()),
        theme,
    )
    .preserve_focus_on_press(true)
    .expanded(open)
    .help(crate::i18n::tr(current.3))
    .h(25.0)
    .px(7.0)
    .gap(5.0)
    .items_center()
    .radius(6.0)
    .fill(if projection.is_read_only() {
        theme.accent.alpha(0.12)
    } else {
        theme.canvas
    })
    .hover(theme.hover)
    .child(
        if projection == ProjectionPolicy::LiveWysiwyg
            && crate::workbench_chrome::actions::writing(view.window)
        {
            static PENCIL: rune::Icon = rune::Icon {
                name: "live-edit",
                view: 16.,
                body: r#"<path d="m2 14 1-4 8.2-8.2a1.3 1.3 0 0 1 1.8 0L14.2 3a1.3 1.3 0 0 1 0 1.8L6 13zM9.5 3.5l3 3" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none" />"#,
            };
            rune::icon(&PENCIL, 14.0)
                .color(theme.accent)
                .a11y_hidden()
        } else {
            text(label.clone())
                .font(theme.label_sm)
                .color(if projection.is_read_only() {
                    theme.accent
                } else {
                    theme.ink
                })
                .a11y_hidden()
        },
    )
    .child(
        rune::icon(&glyphs::CHEVRON_DOWN, 12.0)
            .color(theme.muted)
            .a11y_hidden(),
    )
    .on_press(wk.on_tx(move |state, key, _| {
        state.with_window_mut(key, |w| {
            w.sub.projection_menu = (w.sub.projection_menu != Some(target)).then_some(target);
        });
    }));
    let mut menu = Menu::new(format!("{key_prefix}projection-menu"))
        .label(label)
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomEnd)
        .min_width(210.0)
        .on_close_tx(wk.on_tx(move |state, key, _| {
            state.with_window_mut(key, |w| {
                if w.sub.projection_menu == Some(target) {
                    w.sub.projection_menu = None;
                }
            });
        }));
    for (policy, slug, title, hint) in choices {
        menu = menu.item(
            MenuItem::new(crate::i18n::tr(title))
                .key(format!("{key_prefix}projection-{slug}"))
                .description(crate::i18n::tr(hint))
                .checked(policy == projection)
                .on_select_tx(wk.on_tx(move |state, key, tx| {
                    if let Some(w) = state.windows.get_mut(key) {
                        w.sub.projection_menu = None;
                        if let Some(slot) = target.1
                            && w.sub.dock.active_pane != slot
                        {
                            w.focus_dock_slot(
                                &mut state.workspace,
                                &mut state.app.save_flow,
                                slot,
                                tx,
                            );
                        }
                    }
                    if state.active_doc_id(key) == Some(target.0) {
                        state.route(key, |s| {
                            s.set_projection(policy);
                        });
                        crate::workbench_host::mark_session_dirty(state, key);
                        tx.focus(state.active_editor_key(key), false);
                    }
                })),
        );
    }
    (projection, menu.build(&theme.kit(), overlays))
}

/// The body can hide the raw header only if this pane can render a valid
/// replacement. Missing, unclosed or malformed metadata remains ordinary text.
pub(in crate::view) fn available_frontmatter(
    state: &WindowView<'_>,
    document: &pica_editor::DocumentSession,
    target: (DocumentId, pica_editor::PaneId),
    read_only: bool,
    reveal: &[Range<BufferOffset>],
    hits: &FindHighlights,
) -> Option<Rc<FrontmatterCard>> {
    if !pica_editor::has_frontmatter(document.syntax()) {
        return None;
    }
    let header = document.syntax().top_level_range(0)?;
    // A caret at the start of the first body line is outside the header.
    // The generic inline delimiter check intentionally treats both ends as inside.
    // Nonempty selections normally suppress inline delimiter reveal. Keep
    // selected metadata visible so replacing a value never edits a hidden line.
    let selected = document.pane(target.1).is_some_and(|pane| {
        pane.selections()
            .iter()
            .any(|s| !s.is_empty() && s.start() < header.end)
    });
    if (!read_only
        && (selected
            || reveal.iter().any(|r| {
                r.start < header.end
                    || (r.start == header.end
                        && crate::rich_islands::frontmatter::body_start(document).is_none())
            })))
        || hits
            .active_range()
            .is_some_and(|hit| hit.start < header.end)
    {
        return None;
    }
    let map = state.window.snapshot_cache.borrow();
    let snapshot = map.get(&target)?;
    snapshot
        .frontmatter
        .get_or_init(|| {
            crate::rich_islands::frontmatter::inspect_frontmatter(document).map(Rc::new)
        })
        .clone()
}

pub(in crate::view) fn build_frontmatter_card(
    window: &crate::state::WindowState,
    target: (DocumentId, pica_editor::PaneId),
    revision: pica_buffer::Revision,
    model: &FrontmatterCard,
    key_prefix: &str,
    editable: bool,
    theme: WorkbenchTheme,
) -> El {
    let expanded = window.sub.expanded_frontmatter.contains(&target);
    let (doc_id, pane_id) = target;
    let current = move |w: &crate::state::WindowViewMut<'_>| {
        w.active_document() == Some(doc_id)
            && w.window.active_pane_id(doc_id) == Some(pane_id)
            && !w.window.syntax_studio.is_open()
            && w.projection() == Some(ProjectionPolicy::LiveWysiwyg)
            && w.workspace
                .document(doc_id)
                .is_some_and(|doc| doc.revision() == revision)
    };
    frontmatter_card_view::<WorkbenchState>(
        model,
        theme,
        crate::rich_islands::frontmatter::CardState {
            key_prefix,
            expanded,
            editable,
        },
        move |s, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                if !w
                    .workspace
                    .document(doc_id)
                    .is_some_and(|doc| doc.pane(pane_id).is_some())
                {
                    return;
                }
                let set = &mut w.window.sub.expanded_frontmatter;
                if !set.remove(&target) {
                    set.insert(target);
                }
            });
        },
        move |s, draft, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            s.route(&k, |w| {
                if current(w)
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
                if current(w) {
                    w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
                    tx.focus(w.window.active_editor_key(), false);
                    crate::input::reveal_caret(tx);
                }
            });
        },
    )
}
