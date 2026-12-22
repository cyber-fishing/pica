//! Timeline navigation and the visible rows of a local version.
use super::*;
fn format_relative_age(created_at_secs: u64, now_secs: u64) -> String {
    let diff = now_secs.saturating_sub(created_at_secs);
    if diff < 60 {
        tr("history.just_now")
    } else if diff < 3600 {
        tr_fmt!("history.minutes_ago", n => diff / 60)
    } else if diff < 86_400 {
        tr_fmt!("history.hours_ago", n => diff / 3600)
    } else {
        tr_fmt!("history.days_ago", n => diff / 86_400)
    }
}

/// Renders the Local History Timeline & Three-View Editorial Diff modal overlay.
#[allow(clippy::too_many_arguments)]
pub(crate) fn local_history_overlay_view<S: 'static>(
    doc_title: &str,
    live: (pica_workspace::DocumentId, &DocumentSession),
    timeline: (&LocalHistoryStore, &str),
    viewport_width: f32,
    ui: &LocalHistoryUiState,
    read_only: bool,
    theme: WorkbenchTheme,
    on_dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    on_action: impl Fn(&mut S, HistoryAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let now_secs = now_unix_secs();
    let (store, path) = timeline;
    let rows = store.rows(path);
    let selected_id = ui.selected_id.or_else(|| rows.first().map(|s| s.id));
    let (id, doc) = live;
    let prepared = ui
        .ready(id, doc.revision())
        .filter(|p| p.target.snapshot == selected_id.unwrap_or_default());
    let large = doc.text().len() > MAX_SNAPSHOT_BYTES;
    let narrow = viewport_width < 770.;
    let rail_width = if narrow { 166. } else { 216. };

    let act_close_btn = on_action.clone();
    let act_esc = on_action.clone();
    let act_manual = on_action.clone();

    let mode_btn = |mode: HistoryDiffMode, key: &'static str, label: String| {
        let act = on_action.clone();
        action_chip_tx(
            key,
            label,
            Tone::Neutral,
            ui.diff_mode == mode,
            false,
            theme,
            move |s: &mut S, tx| act(s, HistoryAction::SetMode(mode), tx),
        )
    };

    let mode_switcher = row()
        .key("history-diff-mode-group")
        .padding(2.0)
        .gap(2.0)
        .radius(6.0)
        .fill(theme.sunken)
        .child(mode_btn(
            HistoryDiffMode::Inline,
            "history-mode-inline",
            tr("history.view_inline"),
        ))
        .child(mode_btn(
            HistoryDiffMode::Split,
            "history-mode-split",
            tr("history.view_split"),
        ))
        .child(mode_btn(
            HistoryDiffMode::Snapshot,
            "history-mode-snapshot",
            tr("history.view_snapshot"),
        ));

    let mut title = row()
        .w_full()
        .min_w(0.)
        .items_center()
        .gap(8.)
        .child(icon(&ICON_HISTORY, 15.).color(theme.accent))
        .child(
            text(tr("history.title"))
                .shrink_by(0.)
                .font(theme.heading_sm)
                .color(theme.ink),
        )
        .child(
            text(doc_title.to_owned())
                .min_w(0.)
                .grow(1.)
                .font(theme.detail)
                .color(theme.muted)
                .truncate()
                .help(doc_title.to_owned()),
        );
    let mut modes = prepared
        .filter(|p| !p.hunks.is_empty())
        .map(|_| mode_switcher.shrink_by(0.));
    if !narrow {
        title = title.children(modes.take());
    }
    let title = title
        .children((!large).then(|| {
            action_chip_tx(
                "history-save-snapshot-btn",
                tr("history.save_snapshot"),
                Tone::Accent,
                true,
                false,
                theme,
                move |s: &mut S, tx| act_manual(s, HistoryAction::SaveManualSnapshot, tx),
            )
        }))
        .child(icon_button_tx(
            "history-close-btn",
            "×",
            tr("definitions.close"),
            24.,
            theme,
            move |s: &mut S, tx| act_close_btn(s, HistoryAction::Close, tx),
        ));
    let header = col()
        .w_full()
        .min_w(0.)
        .shrink_by(0.)
        .px(if narrow { 12. } else { 16. })
        .py(10.)
        .gap(6.)
        .child(title)
        .children(modes.map(|m| row().w_full().justify_center().child(m)))
        .children((large && !rows.is_empty()).then(|| {
            text(tr("history.too_large"))
                .w_full()
                .wrap_anywhere()
                .font(theme.caption)
                .color(theme.muted)
        }));

    let mut rail_rows = col().w_full().gap(4.0).padding(8.0);
    for snap in rows.iter() {
        let is_selected = selected_id == Some(snap.id);
        let same = prepared
            .is_some_and(|p| p.live_len == snap.byte_len && p.live_hash == snap.content_hash);
        let count = tr_fmt!("history.chars_count",count=>snap.char_count);
        let time = chrono::DateTime::from_timestamp(
            i64::try_from(snap.created_at_secs).unwrap_or_default(),
            0,
        )
        .map(|stamp| {
            stamp
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| format_relative_age(snap.created_at_secs, now_secs));
        let reason = snap.reason.label();
        let status = if same {
            tr("history.same_as_current")
        } else {
            count.clone()
        };
        let label = format!("{reason} · {time} · {count}");
        let act_sel = on_action.clone();
        let snap_id = snap.id;
        rail_rows = rail_rows.child(
            col()
                .key(format!("history-snap-{}", snap.id))
                .role("option")
                .label(label.clone())
                .a11y_selected(is_selected)
                .help(label)
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(3.0)
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .fill(if is_selected {
                    theme.accent.alpha(if theme.dark { 0.16 } else { 0.11 })
                } else {
                    Color::TRANSPARENT
                })
                .hover(if is_selected {
                    theme.accent.alpha(if theme.dark { 0.20 } else { 0.14 })
                } else {
                    theme.hover
                })
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    act_sel(s, HistoryAction::Select(snap_id), tx)
                })
                .child(
                    text(time)
                        .w_full()
                        .truncate()
                        .font(if is_selected {
                            theme.label_sm
                        } else {
                            theme.detail
                        })
                        .color(theme.ink),
                )
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(6.)
                        .child(
                            text(reason)
                                .min_w(0.)
                                .truncate()
                                .font(theme.caption)
                                .color(theme.muted),
                        )
                        .children((!narrow || same).then(|| {
                            text(status)
                                .font(theme.caption)
                                .a11y_hidden()
                                .color(if same { theme.accent } else { theme.muted })
                                .shrink_by(0.)
                        })),
                ),
        );
    }

    let left_rail = col()
        .key("history-rail")
        .w(rail_width)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .fill(theme.sunken.alpha(0.56))
        .child(
            col()
                .key("history-rail-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pr(3.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(10.0)
                .child(rail_rows)
                .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
                .grow(1.0)
                .min_h(0.0),
        );

    // Right main stage: virtualized diff hunks (`El::virtual_rows`) or full snapshot view.
    let mut restore_footer = el();
    let stage_scroll = if let Some(prepared) = prepared {
        let comparison = Arc::clone(prepared);
        let target = comparison.target;
        let mode = ui.diff_mode;
        let version = target
            .snapshot
            .wrapping_mul(31)
            .wrapping_add(comparison.live_hash)
            .wrapping_add(target.revision.get().rotate_left(16))
            .wrapping_add((mode as u64) << 56)
            .wrapping_add(u64::from(read_only) << 60)
            ^ theme.cache_signature();
        let same = comparison.hunks.is_empty();
        if !read_only && !same {
            let act_restore = on_action.clone();
            restore_footer = row()
                .w_full()
                .px(14.)
                .py(10.)
                .items_center()
                .gap(8.)
                .justify_between()
                .child(
                    text(tr_fmt!("history.hunks_summary",count=>comparison.hunks.len()))
                        .font(theme.caption)
                        .color(theme.muted)
                        .min_w(0.)
                        .truncate(),
                )
                .child(action_chip_tx(
                    "history-restore-full-btn",
                    tr("history.restore_version"),
                    Tone::Primary,
                    true,
                    false,
                    theme,
                    move |s: &mut S, tx| {
                        act_restore(s, HistoryAction::Restore { target, hunk: None }, tx)
                    },
                ));
        }
        if mode == HistoryDiffMode::Snapshot || same {
            let count = comparison.chunks.len().max(1);
            virtual_diff_list(
                "history-diff-scroll",
                "history-snapshot-rows",
                count,
                120.,
                version,
                16.,
                &kit,
                move |_s: &S, idx: usize| Cow::Owned(format!("history-snapshot-row-{idx}")),
                move |_s: &S, idx: usize| {
                    let Some(range) = comparison.chunks.get(idx) else {
                        return empty_state(
                            "history-empty-version",
                            tr("history.empty_version"),
                            None,
                            theme,
                        );
                    };
                    let part = &comparison.snapshot.content[range.clone()];
                    let line = part.strip_suffix('\n').unwrap_or(part);
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    text(if line.is_empty() { " " } else { line }.to_owned())
                        .w_full()
                        .min_w(0.)
                        .font(theme.ui)
                        .color(theme.ink)
                        .wrap_anywhere()
                },
            )
        } else {
            virtual_diff_list(
                "history-diff-scroll",
                "history-diff-rows",
                comparison.pieces.len(),
                148.,
                version,
                12.,
                &kit,
                move |_s: &S, idx: usize| Cow::Owned(format!("history-hunk-row-{idx}")),
                move |_s: &S, idx: usize| {
                    let Some(piece) = comparison.pieces.get(idx) else {
                        return empty_virtual_row(148.);
                    };
                    col()
                        .w_full()
                        .min_w(0.)
                        .pb(10.)
                        .child(build_history_hunk_card(
                            &comparison,
                            piece,
                            idx,
                            mode,
                            read_only,
                            theme,
                            on_action.clone(),
                        ))
                },
            )
        }
    } else {
        let message = if store.loading || ui.busy() {
            "history.loading"
        } else if large && rows.is_empty() {
            "history.too_large"
        } else if selected_id.is_some_and(|key| store.find(path, key).is_none()) {
            "history.damaged"
        } else {
            "history.unavailable"
        };
        col()
            .key("history-diff-scroll")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(18.)
            .center()
            .child(
                text(tr(message))
                    .font(theme.ui)
                    .color(theme.muted)
                    .wrap_anywhere()
                    .w_full(),
            )
    };

    let right_stage = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(stage_scroll)
        .child(restore_footer);

    let panel = col()
        .on_key(move |s: &mut S, ev: &KeyEvent, tx| {
            if matches!(ev.key, Key::Escape) {
                act_esc(s, HistoryAction::Close, tx);
                true
            } else {
                false
            }
        })
        .child(header)
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .children((!rows.is_empty()).then_some(left_rail))
                .child(right_stage),
        );

    let label = tr("history.title");
    let card = crate::theme::frosted_surface(
        panel
            .key("local-history-dialog")
            .role("dialog")
            .label(label.clone())
            .w_full()
            .max_w(if large && rows.is_empty() { 460. } else { 920. })
            .h_full()
            .max_h(if large && rows.is_empty() { 146. } else { 580. })
            .clip_rounded(10.0)
            .transition(crate::ui_kit::overlay_transition(0.97))
            .on_press(|_: &mut S| {}),
        theme,
        10.0,
    );
    row()
        .key("local-history-overlay")
        .role("dialog")
        .label(label)
        .w_full()
        .h_full()
        .px(20.0)
        .py(20.0)
        .absolute(0.0, 0.0)
        .fill(theme.kit().c.scrim)
        .center()
        .modal(true, |_: &mut S| {})
        .on_press(on_dismiss)
        .child(card)
}

fn build_history_hunk_card<S: 'static>(
    comparison: &preview::Prepared,
    piece: &preview::Piece,
    idx: usize,
    mode: HistoryDiffMode,
    read_only: bool,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, HistoryAction, &mut Tx) + 'static,
) -> El {
    let hunk = &comparison.hunks[piece.hunk];
    let before = &hunk.before[piece.before.clone()];
    let after = &hunk.after[piece.after.clone()];
    let ops = if before != after && before.trim_end() == after.trim_end() {
        let visible = |s: &str| {
            let prefix = s.trim_end();
            let suffix = s[prefix.len()..]
                .replace(' ', "·")
                .replace('\t', "⇥")
                .replace('\r', "␍")
                .replace('\n', "⏎\n");
            format!("{prefix}{suffix}")
        };
        diff_editorial_tokens(&visible(before), &visible(after))
    } else {
        diff_editorial_tokens(before.trim_end(), after.trim_end())
    };
    let style = EditorialDiffStyle::history(theme);
    let hunk_idx = piece.hunk;
    let target = comparison.target;
    let header = piece.first.then(|| {
        let button = (!read_only).then(|| {
            action_chip_tx(
                format!("history-restore-hunk-{hunk_idx}"),
                tr(if hunk.grouped {
                    "history.restore_group"
                } else {
                    "history.restore_section"
                }),
                Tone::Accent,
                true,
                false,
                theme,
                move |s: &mut S, tx| {
                    on_action(
                        s,
                        HistoryAction::Restore {
                            target,
                            hunk: Some(hunk_idx),
                        },
                        tx,
                    );
                },
            )
        });
        hunk_header_bar(
            tr_fmt!("history.section_index", n=>hunk_idx+1),
            button,
            theme,
        )
    });

    let body = match mode {
        HistoryDiffMode::Inline => col()
            .w_full()
            .min_w(0.0)
            .padding(12.0)
            .child(editorial_inline_diff_el(&ops, style)),
        HistoryDiffMode::Split => editorial_split_diff_el(
            &ops,
            tr("history.col_snapshot"),
            tr("history.col_current"),
            style,
            theme,
        ),
        HistoryDiffMode::Snapshot => el(),
    };

    sunken_card(theme)
        .key(format!("history-hunk-card-{idx}"))
        .px(0.0)
        .py(0.0)
        .gap(0.0)
        .clip_rounded(7.0)
        .children(header)
        .child(body)
}
