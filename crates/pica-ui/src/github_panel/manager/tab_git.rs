use pica_git::ConflictResolution;
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, TextInput};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;

use super::super::state::{GitHubHostAction, GitHubHostState};
use super::PendingConfirm;
use super::tab_sync::local_target_selector_view;

// ---------------------------------------------------------------------------
// Tab 4: Branches, Merge Preview, Conflict Resolution & History Revert
// ---------------------------------------------------------------------------

pub(super) fn tab_git_view<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let mut root = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(local_target_selector_view(host, theme, access));

    if mgr.is_git_repo == Some(false) {
        return root.child(
            Callout::info()
                .description(i18n::tr("github_manager.sync_not_git_repo"))
                .build(&kit),
        );
    }

    // Conflict resolution banner when merging or conflicted.
    if let Some(status) = mgr.git_status.as_ref()
        && (status.has_conflicts || status.is_merging)
    {
        let conflicted: Vec<&pica_git::FileChange> =
            status.files.iter().filter(|f| f.conflicted).collect();
        let mut cbox = crate::ui_kit::sunken_card(theme)
            .key("gh-mgr-conflicts")
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .child(
                        text(i18n::tr_fmt!(
                            "github_manager.git_merge_conflicts",
                            count => conflicted.len()
                        ))
                        .font(theme.heading_sm)
                        .color(theme.error),
                    )
                    .child(spacer())
                    .child(
                        Button::new(i18n::tr("github_manager.git_abort_merge"))
                            .variant(ButtonVariant::Danger)
                            .control_size(ControlSize::Small)
                            .disabled(mgr.busy)
                            .on_press(move |s: &mut S| access(s).manager.abort_local_merge())
                            .build(&kit)
                            .key("gh-mgr-abort-merge"),
                    ),
            );
        for (cidx, file) in conflicted.iter().enumerate() {
            let p_ours = file.path.clone();
            let p_theirs = file.path.clone();
            let p_mark = file.path.clone();
            let full_path = mgr.local_target.as_ref().map(|r| r.join(&file.path));
            let mut crow = row()
                .w_full()
                .center_y()
                .gap(6.0)
                .flex_wrap()
                .px(8.0)
                .py(5.0)
                .radius(5.0)
                .fill(theme.paper)
                .child(
                    text(file.path.clone())
                        .font(theme.mono_sm)
                        .color(theme.ink)
                        .clamp_in_box(1)
                        .grow(1.0),
                )
                .child(
                    Button::new(i18n::tr("github_manager.git_resolve_ours"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s)
                                .manager
                                .resolve_local_conflict(p_ours.clone(), ConflictResolution::Ours);
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-conflict-ours-{cidx}")),
                )
                .child(
                    Button::new(i18n::tr("github_manager.git_resolve_theirs"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.resolve_local_conflict(
                                p_theirs.clone(),
                                ConflictResolution::Theirs,
                            );
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-conflict-theirs-{cidx}")),
                )
                .child(
                    Button::new(i18n::tr("github_manager.git_mark_resolved"))
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.resolve_local_conflict(
                                p_mark.clone(),
                                ConflictResolution::MarkResolved,
                            );
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-conflict-mark-{cidx}")),
                );
            if let Some(abs) = full_path {
                crow = crow.child(
                    Button::new(i18n::tr("github_manager.sites_open_source"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S| {
                            access(s)
                                .actions
                                .push(GitHubHostAction::OpenWorkspaceFile(abs.clone()));
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-conflict-open-{cidx}")),
                );
            }
            cbox = cbox.child(crow);
        }
        root = root.child(cbox);
    }

    // Left pane: Branches + Create Branch + Merge Preview.
    let mut branches_pane = crate::ui_kit::sunken_card(theme)
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(i18n::tr("github_manager.git_branches"))
                .font(theme.heading_sm)
                .color(theme.ink),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&mgr.new_branch_name)
                        .label(i18n::tr("github_manager.git_new_branch"))
                        .placeholder(i18n::tr("github_manager.git_branch_name_placeholder"))
                        .width(None)
                        .on_edit(move |s: &mut S| &mut access(s).manager.new_branch_name)
                        .on_submit(move |s: &mut S, _: &mut Tx| {
                            access(s).manager.create_local_branch();
                        })
                        .build(&kit)
                        .key("gh-mgr-new-branch-input"),
                )
                .child(
                    Button::new(i18n::tr("github_manager.git_create_branch"))
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy || mgr.new_branch_name.text.trim().is_empty())
                        .on_press(move |s: &mut S| access(s).manager.create_local_branch())
                        .build(&kit)
                        .key("gh-mgr-create-branch-btn"),
                ),
        );

    if let Some(preview) = &mgr.merge_preview {
        let callout = if preview.already_up_to_date {
            Callout::info()
                .description(i18n::tr("github_manager.git_merge_up_to_date"))
                .build(&kit)
        } else if preview.clean {
            Callout::success()
                .description(format!(
                    "{} ({} → {})",
                    i18n::tr("github_manager.git_merge_clean"),
                    preview.source,
                    preview.target
                ))
                .build(&kit)
        } else {
            Callout::warning()
                .description(format!(
                    "{} ({})",
                    i18n::tr_fmt!(
                        "github_manager.git_merge_conflicts",
                        count => preview.conflicts.len()
                    ),
                    preview.conflicts.join(", ")
                ))
                .build(&kit)
        };
        branches_pane = branches_pane.child(callout);
    }

    let mut branch_list = col()
        .w_full()
        .gap(4.0)
        .max_h(280.0)
        .scroll(ScrollSpec::default());
    for (bidx, branch) in mgr.git_branches.iter().enumerate() {
        let mut brow = row()
            .w_full()
            .center_y()
            .gap(6.0)
            .flex_wrap()
            .px(8.0)
            .py(5.0)
            .radius(5.0)
            .fill(theme.paper)
            .child(
                text(branch.name.clone())
                    .font(theme.mono_sm)
                    .color(theme.ink)
                    .clamp_in_box(1),
            )
            .child(
                text(branch.commit_short.clone())
                    .font(theme.mono_xs)
                    .color(theme.muted),
            );
        if branch.is_current {
            brow = brow.child(
                Badge::new(i18n::tr("github_manager.git_current_badge"))
                    .variant(BadgeVariant::Accent)
                    .build(&kit),
            );
        }
        if branch.is_remote {
            brow = brow.child(
                Badge::new(i18n::tr("github_manager.git_remote_badge"))
                    .variant(BadgeVariant::Subtle)
                    .build(&kit),
            );
        }
        brow = brow.child(spacer());
        if !branch.is_current {
            let b_checkout = branch.name.clone();
            let b_preview = branch.name.clone();
            let b_merge = branch.name.clone();
            if !branch.is_remote {
                brow = brow.child(
                    Button::new(i18n::tr("github_manager.git_checkout"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.checkout_local_branch(b_checkout.clone());
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-git-checkout-{bidx}")),
                );
            }
            brow = brow
                .child(
                    Button::new(i18n::tr("github_manager.git_preview_merge"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.preview_local_merge(b_preview.clone());
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-git-preview-merge-{bidx}")),
                )
                .child(
                    Button::new(i18n::tr("github_manager.git_merge_into_current"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.merge_local_branch(b_merge.clone());
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-git-merge-{bidx}")),
                );
            if !branch.is_remote {
                let b_del = branch.name.clone();
                brow = brow.child(
                    Button::new(i18n::tr("github_manager.git_delete_branch"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.confirm = Some(PendingConfirm::DeleteBranch {
                                name: b_del.clone(),
                            });
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-git-del-branch-{bidx}")),
                );
            }
        }
        branch_list = branch_list.child(brow);
    }
    branches_pane = branches_pane.child(branch_list);

    // Right pane: Commit History with Revert.
    let mut history_pane = crate::ui_kit::sunken_card(theme)
        .w(340.0)
        .shrink_by(0.0)
        .gap(8.0)
        .child(
            text(i18n::tr("github_manager.git_history"))
                .font(theme.heading_sm)
                .color(theme.ink),
        );
    let mut commit_list = col()
        .w_full()
        .gap(4.0)
        .max_h(330.0)
        .scroll(ScrollSpec::default());
    for (idx, commit) in mgr.git_log.iter().enumerate() {
        let sha = commit.sha.clone();
        let short = commit.short_sha.clone();
        let date_short: String = commit.date_iso.chars().take(10).collect();
        commit_list = commit_list.child(
            row()
                .w_full()
                .center_y()
                .gap(6.0)
                .px(8.0)
                .py(6.0)
                .radius(5.0)
                .fill(theme.paper)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(commit.summary.clone())
                                .font(theme.label_sm)
                                .color(theme.ink)
                                .clamp_in_box(1),
                        )
                        .child(
                            text(format!(
                                "{} · {} · {date_short}",
                                commit.short_sha, commit.author
                            ))
                            .font(theme.caption)
                            .color(theme.muted)
                            .clamp_in_box(1),
                        ),
                )
                .child(
                    Button::new(i18n::tr("github_manager.git_revert"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.confirm = Some(PendingConfirm::RevertCommit {
                                sha: sha.clone(),
                                short_sha: short.clone(),
                            });
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-git-revert-{idx}")),
                ),
        );
    }
    history_pane = history_pane.child(commit_list);

    root.child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(branches_pane)
            .child(history_pane),
    )
}
