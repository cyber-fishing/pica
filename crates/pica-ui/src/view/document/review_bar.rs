//! Single-line unified Agent Review Bar and anchored Change List dropdown (#585 §3).
//!
//! Strictly enforces `#583` & `#585`:
//! - Single horizontal row (`no flex_wrap`), pure paper fill + 1px bottom hairline,
//! - Zero colored status badges or internal CoW/Proposal/Hunk jargon,
//! - Exactly 4 quiet control groups:
//!   1. Change List dropdown trigger (`2 文件 · 5 处改动 ▾`),
//!   2. Cross-file progress & prev/next navigation (`2 / 5  ↑  ↓`),
//!   3. View switcher (`文中修订 | 对照 | 终稿预览`),
//!   4. Unified global actions (`全部放弃` / `全部采纳`).

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
use crate::ui_kit::{Tone, action_chip_tx, button_base};

pub(crate) const REVIEW_CHANGES_TRIGGER_KEY: &str = "agent-review-changes-trigger";
pub(crate) const REVIEW_CHANGES_POPOVER_KEY: &str = "agent-review-changes-popover";

/// Returns `true` when the active document pane should display the single
/// unified in-editor Agent Review Bar (covering merged inline hunks, multi-agent
/// merge conflicts, open CoW branches, and staged structural proposals).
#[must_use]
pub(crate) fn should_show_unified_review_bar(host: &WorkbenchState) -> bool {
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
    let wk = WinKey::new(window_key);
    let file_changes = host.app.inline_review.unified_file_changes(&host.workspace);
    let file_proposals = crate::agent_inline_review::staged_file_proposals(&host.workspace);
    let cow_branches = host.workspace.mcp().cow_branch_count();

    let total_items: usize = file_changes.iter().map(|f| f.change_count).sum::<usize>()
        + file_proposals.len()
        + if file_changes.is_empty() && file_proposals.is_empty() {
            cow_branches
        } else {
            0
        };
    let total_files = {
        let mut names = std::collections::BTreeSet::new();
        for f in &file_changes {
            names.insert(f.path.as_str().to_owned());
        }
        for p in &file_proposals {
            if let Some(ref jp) = p.jump_path {
                names.insert(jp.as_str().to_owned());
            } else {
                names.insert(format!("proposal:{}", p.proposal_id));
            }
        }
        names.len().max(usize::from(total_items > 0))
    };

    let count = total_items.max(1);
    let trigger_label = if total_files <= 1 {
        if count == 1 {
            crate::i18n::tr("review.changes_trigger_singular")
        } else {
            crate::i18n::tr_fmt!("review.changes_trigger_one", count => count)
        }
    } else {
        crate::i18n::tr_fmt!(
            "review.changes_trigger_multi",
            files => total_files,
            count => count
        )
    };
    let menu_open = host.with_window(window_key, |w| {
        w.sub.review_changes_menu_open
            && crate::ui_layers::resolve_window_popover_unblocked(w)
                == Some(crate::ui_layers::ActivePopoverLayer::ReviewChangesList)
    }) == Some(true);

    // Group 1: Quiet Change List dropdown trigger (no colored pill badges).
    let trigger = button_base(REVIEW_CHANGES_TRIGGER_KEY, trigger_label.clone(), theme)
        .preserve_focus_on_press(true)
        .expanded(menu_open)
        .help(crate::i18n::tr("review.keyboard_hint"))
        .h(26.0)
        .px(8.0)
        .gap(5.0)
        .items_center()
        .radius(6.0)
        .fill(if menu_open {
            theme.hover
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .on_press(wk.on_tx(|s, k, tx| {
            tx.instant();
            s.with_window_mut(k, |w| {
                let next = !w.sub.review_changes_menu_open;
                w.dismiss_all_popovers();
                w.sub.review_changes_menu_open = next;
            });
        }))
        .child(
            text(trigger_label)
                .font(theme.label_sm)
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(
            rune::icon(&rune_kit::glyphs::CHEVRON_DOWN, 12.0)
                .color(theme.muted)
                .a11y_hidden(),
        );

    // Group 2: Cross-file progress counter + Prev / Next navigation.
    static CHEVRON_UP_ICON: rune::Icon = rune::Icon {
        name: "review-chevron-up",
        view: 16.0,
        body: r#"<path d="M4.5 9.5L8 6L11.5 9.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    };
    let nav_pos = host
        .app
        .inline_review
        .nav_position(&host.workspace, Some(active_doc));
    let mut nav_group = row().shrink_by(0.0).items_center().gap(2.0);
    if let Some((cur, total)) = nav_pos {
        let counter_label = format!("{cur}/{total}");
        nav_group = nav_group
            .child(
                text(counter_label)
                    .key("agent-inline-nav-counter")
                    .font(theme.caption.features(crate::theme::TNUM))
                    .color(theme.muted)
                    .px(4.0),
            )
            .child(
                button_base(
                    "agent-inline-prev",
                    crate::i18n::tr("review.inline_prev"),
                    theme,
                )
                .help(format!("{} (Alt+↑)", crate::i18n::tr("review.inline_prev")))
                .preserve_focus_on_press(true)
                .size(24.0, 24.0)
                .center()
                .radius(5.0)
                .fill(Color::TRANSPARENT)
                .on_press(wk.on_tx(|s, k, tx| {
                    tx.instant();
                    crate::workbench_host::inline_review_navigate(s, k, false, tx);
                }))
                .child(
                    rune::icon(&CHEVRON_UP_ICON, 13.0)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
            )
            .child(
                button_base(
                    "agent-inline-next",
                    crate::i18n::tr("review.inline_next"),
                    theme,
                )
                .help(format!("{} (Alt+↓)", crate::i18n::tr("review.inline_next")))
                .preserve_focus_on_press(true)
                .size(24.0, 24.0)
                .center()
                .radius(5.0)
                .fill(Color::TRANSPARENT)
                .on_press(wk.on_tx(|s, k, tx| {
                    tx.instant();
                    crate::workbench_host::inline_review_navigate(s, k, true, tx);
                }))
                .child(
                    rune::icon(&rune_kit::glyphs::CHEVRON_DOWN, 13.0)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
            );
    }

    // Group 3: Compact view switcher (`文中修订 | 对照 | 终稿预览`).
    let active_mode = host.app.inline_review.view_mode();
    let mut mode_switcher = row()
        .key("agent-inline-mode-group")
        .role("radiogroup")
        .label("Diff view mode")
        .min_w(0.0)
        .shrink()
        .flex_wrap()
        .items_center()
        .padding(2.0)
        .gap(2.0)
        .radius(6.0)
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
                .h(22.0)
                .px(7.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.paper
                } else {
                    Color::TRANSPARENT
                })
                .hover(if selected { theme.paper } else { theme.hover })
                .on_press(wk.on_tx(move |s, k, tx| {
                    tx.instant();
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

    // Group 4: Unified global Discard All / Accept All.
    let global_actions = row()
        .min_w(0.0)
        .shrink()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(
            action_chip_tx(
                "agent-inline-revert-all",
                crate::i18n::tr("review.inline_revert_all"),
                Tone::Danger,
                false,
                false,
                theme,
                wk.on_tx(|s, k, tx| {
                    crate::workbench_host::inline_review_decide_all_unified(s, k, false, tx);
                }),
            )
            .h(24.0)
            .radius(5.0)
            .preserve_focus_on_press(true),
        )
        .child(
            action_chip_tx(
                "agent-inline-keep-all",
                crate::i18n::tr("review.inline_keep_all"),
                Tone::Primary,
                true,
                false,
                theme,
                wk.on_tx(|s, k, tx| {
                    crate::workbench_host::inline_review_decide_all_unified(s, k, true, tx);
                }),
            )
            .h(24.0)
            .radius(5.0)
            .preserve_focus_on_press(true),
        );

    let left_cluster = row()
        .min_w(0.0)
        .shrink()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(trigger)
        .child(nav_group);

    let right_cluster = row()
        .min_w(0.0)
        .shrink()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(mode_switcher)
        .child(global_actions);

    row()
        .key("agent-inline-review-bar")
        .motion(rune::Spring::NONE)
        .instant_changes()
        .role("region")
        .label("Agent changes review")
        .preserve_focus_on_press(true)
        .w_full()
        .min_h(38.0)
        .px(12.0)
        .py(5.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(6.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.kit().c.border_muted)
        .child(left_cluster)
        .child(right_cluster)
}

/// Builds the header and scrollable list content for the Review Bar's anchored
/// Change List dropdown popover (`ActivePopoverLayer::ReviewChangesList`, `#585 §3`).
pub(crate) fn build_review_changes_popover_parts(
    host: &WorkbenchState,
    window_key: &str,
    theme: WorkbenchTheme,
) -> (El, El) {
    let wk = WinKey::new(window_key);
    let active_doc = host.active_doc_id(window_key);
    let file_changes = host.app.inline_review.unified_file_changes(&host.workspace);
    let file_proposals = crate::agent_inline_review::staged_file_proposals(&host.workspace);

    let header = col()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            text(crate::i18n::tr("review.changes_menu_title"))
                .font(theme.caption_strong)
                .color(theme.ink),
        )
        .child(
            text(crate::i18n::tr("review.keyboard_hint"))
                .font(theme.micro)
                .color(theme.muted),
        );

    let mut list = col().w_full().py(4.0).gap(2.0);
    for (idx, entry) in file_changes.into_iter().enumerate() {
        let is_current = active_doc.is_some() && entry.document == active_doc;
        let file_name = entry.path.file_name().to_owned();
        let count_text =
            crate::i18n::tr_fmt!("review.changes_file_count", count => entry.change_count);
        let jump_path = entry.path.clone();
        let jump_doc = entry.document;
        let jump_target = entry.first_target;
        let jump_range = entry.first_range.clone();
        let dec_doc = entry.document;
        let dec_props_rej = entry.proposal_ids.clone();
        let dec_props_acc = entry.proposal_ids;

        let file_btn = row()
            .key(format!("agent-review-change-file-{idx}"))
            .role("button")
            .label(format!("{file_name} ({count_text})"))
            .focusable(true)
            .preserve_focus_on_press(true)
            .grow(1.0)
            .min_w(0.0)
            .items_center()
            .gap(6.0)
            .py(4.0)
            .px(6.0)
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .fill(if is_current {
                theme.accent.alpha(0.08)
            } else {
                Color::TRANSPARENT
            })
            .hover(theme.hover)
            .on_press(wk.on_tx(move |s, k, tx| {
                crate::workbench_host::inline_review_jump_to_file(
                    s,
                    k,
                    jump_path.clone(),
                    jump_doc,
                    jump_target,
                    jump_range.clone(),
                    tx,
                );
            }))
            .child(
                text(file_name)
                    .font(if is_current {
                        theme.caption_strong
                    } else {
                        theme.caption
                    })
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            )
            .child(
                text(count_text)
                    .font(theme.micro.features(crate::theme::TNUM))
                    .color(theme.muted)
                    .shrink_by(0.0),
            );

        let file_row = row()
            .w_full()
            .px(6.0)
            .items_center()
            .gap(4.0)
            .child(file_btn)
            .child(
                action_chip_tx(
                    format!("agent-review-change-file-discard-{idx}"),
                    crate::i18n::tr("review.inline_undo"),
                    Tone::Danger,
                    false,
                    false,
                    theme,
                    wk.on_tx(move |s, k, tx| {
                        crate::workbench_host::inline_review_decide_file_unified(
                            s,
                            k,
                            dec_doc,
                            &dec_props_rej,
                            false,
                            tx,
                        );
                    }),
                )
                .h(22.0)
                .preserve_focus_on_press(true),
            )
            .child(
                action_chip_tx(
                    format!("agent-review-change-file-accept-{idx}"),
                    crate::i18n::tr("review.inline_keep"),
                    Tone::Subtle,
                    true,
                    false,
                    theme,
                    wk.on_tx(move |s, k, tx| {
                        crate::workbench_host::inline_review_decide_file_unified(
                            s,
                            k,
                            dec_doc,
                            &dec_props_acc,
                            true,
                            tx,
                        );
                    }),
                )
                .h(22.0)
                .preserve_focus_on_press(true),
            );
        list = list.child(file_row);
    }

    if !file_proposals.is_empty() {
        list = list.child(
            text(crate::i18n::tr("review.changes_struct_section"))
                .font(theme.micro)
                .color(theme.muted)
                .px(12.0)
                .pt(6.0)
                .pb(2.0),
        );
        for item in file_proposals {
            let pid = item.proposal_id;
            let prop_row = row()
                .key(format!("agent-staged-file-proposal-{pid}"))
                .w_full()
                .px(10.0)
                .py(4.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(item.summary)
                                .font(theme.caption)
                                .color(theme.ink)
                                .truncate()
                                .min_w(0.0),
                        )
                        .child(
                            text(format!("{} · {}", item.client, item.kind))
                                .font(theme.micro)
                                .color(theme.muted)
                                .truncate()
                                .min_w(0.0),
                        ),
                )
                .child(
                    row()
                        .shrink_by(0.0)
                        .items_center()
                        .gap(4.0)
                        .child(
                            action_chip_tx(
                                format!("agent-staged-proposal-reject-{pid}"),
                                crate::i18n::tr("review.inline_undo"),
                                Tone::Danger,
                                false,
                                false,
                                theme,
                                wk.on_tx(move |s, k, tx| {
                                    tx.instant();
                                    let _ = crate::workbench_host::inline_review_decide_proposal_and_advance(
                                        s, k, pid, false, tx,
                                    );
                                }),
                            )
                            .h(22.0)
                            .preserve_focus_on_press(true),
                        )
                        .child(
                            action_chip_tx(
                                format!("agent-staged-proposal-accept-{pid}"),
                                crate::i18n::tr("review.inline_keep"),
                                Tone::Primary,
                                true,
                                false,
                                theme,
                                wk.on_tx(move |s, k, tx| {
                                    tx.instant();
                                    let _ = crate::workbench_host::inline_review_decide_proposal_and_advance(
                                        s, k, pid, true, tx,
                                    );
                                }),
                            )
                            .h(22.0)
                            .preserve_focus_on_press(true),
                        ),
                );
            list = list.child(prop_row);
        }
    }

    (header, list)
}
