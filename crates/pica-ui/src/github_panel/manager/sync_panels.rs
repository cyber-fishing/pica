//! Secondary views of the Sync tab: conflicts, branches, history, overwrites.

use std::sync::Arc;

use pica_git::{ConflictResolution, FileChange, OverwriteDirection, WorkspaceGitStatus};
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, ControlSize, IconButton, IconButtonVariant, TextInput, glyphs,
};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;

use super::super::state::{GitHubHostAction, GitHubHostState};
use super::widgets::beside_button;
use super::{PendingConfirm, SyncPanel};

/// Affected files listed in an overwrite preview.
const MAX_LISTED_FILES: usize = 100;

fn panel_header<S: 'static, F>(title: String, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let back = i18n::tr("github_manager.back");
    row()
        .w_full()
        .center_y()
        .gap(6.0)
        .child(
            IconButton::new(&glyphs::CHEVRON_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(back.clone())
                .help(back)
                .on_press(move |s: &mut S| {
                    let mgr = &mut access(s).manager;
                    mgr.confirm = None;
                    mgr.show_sync_panel(SyncPanel::Changes);
                })
                .build(&theme.kit())
                .key("gh-mgr-sync-back"),
        )
        .child(text(title).font(theme.heading_sm).color(theme.ink))
}

fn list_row(theme: WorkbenchTheme) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(8.0)
        .px(8.0)
        .py(5.0)
        .radius(5.0)
        .fill(theme.sunken)
}

/// Lists conflicted files with one-press resolutions.
pub(super) fn conflicts_card<S: 'static, F>(
    host: &GitHubHostState,
    status: &WorkspaceGitStatus,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let conflicted: Vec<&FileChange> = status.files.iter().filter(|f| f.conflicted).collect();
    let mut card = col()
        .key("gh-mgr-conflicts")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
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
                    .color(theme.ink),
                )
                .child(spacer())
                .children(status.is_merging.then(|| {
                    Button::new(i18n::tr("github_manager.git_abort_merge"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| access(s).manager.abort_local_merge())
                        .build(&kit)
                        .key("gh-mgr-abort-merge")
                })),
        )
        .child(
            text(i18n::tr("github_manager.git_conflict_hint"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    let can_open = mgr.target_is_active_workspace();
    let mut list = col()
        .w_full()
        .gap(4.0)
        .max_h(300.0)
        .scroll(ScrollSpec::default());
    for file in conflicted {
        let mut line = list_row(theme).child(
            text(file.path.clone())
                .font(theme.detail)
                .color(theme.ink)
                .clamp_in_box(1)
                .grow(1.0),
        );
        if can_open && let Some(root) = &mgr.local_target {
            let path = root.join(&file.path);
            line = line.child(
                Button::new(i18n::tr("github_manager.edit_in_pica"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        access(s)
                            .actions
                            .push(GitHubHostAction::OpenWorkspaceFile(path.clone()));
                    })
                    .build(&kit)
                    .key(format!("gh-mgr-conflict-open-{}", file.path)),
            );
        }
        for (id, label, resolution) in [
            (
                "ours",
                "github_manager.git_resolve_ours",
                ConflictResolution::Ours,
            ),
            (
                "theirs",
                "github_manager.git_resolve_theirs",
                ConflictResolution::Theirs,
            ),
            (
                "mark",
                "github_manager.git_mark_resolved",
                ConflictResolution::MarkResolved,
            ),
        ] {
            let path = file.path.clone();
            line = line.child(
                Button::new(i18n::tr(label))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| {
                        access(s)
                            .manager
                            .resolve_local_conflict(path.clone(), resolution);
                    })
                    .build(&kit)
                    .key(format!("gh-mgr-conflict-{id}-{}", file.path)),
            );
        }
        list = list.child(line);
    }
    card = card.child(rune_kit::ScrollBar::scroll_bar(list, &kit));
    card
}

/// Create, merge, and delete branches. Merging always previews first.
pub(super) fn branches_panel<S: 'static, F>(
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
        .key("gh-mgr-branches")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(panel_header(
            i18n::tr("github_manager.git_branches"),
            theme,
            access,
        ))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(beside_button(
                    TextInput::new(&mgr.new_branch_name)
                        .label(i18n::tr("github_manager.git_new_branch"))
                        .placeholder(i18n::tr("github_manager.git_new_branch"))
                        .width(None)
                        .on_edit(move |s: &mut S| &mut access(s).manager.new_branch_name)
                        .on_submit(move |s: &mut S, _: &mut Tx| {
                            access(s).manager.create_local_branch();
                        })
                        .build(&kit)
                        .key("gh-mgr-new-branch-input"),
                ))
                .child(
                    Button::new(i18n::tr("github_manager.git_create_branch"))
                        .variant(ButtonVariant::Outline)
                        .disabled(mgr.busy || mgr.new_branch_name.text.trim().is_empty())
                        .on_press(move |s: &mut S| access(s).manager.create_local_branch())
                        .build(&kit)
                        .key("gh-mgr-create-branch-btn"),
                ),
        );
    root = root.children(merge_preview_card(host, theme, access));

    let mut list = col()
        .w_full()
        .gap(4.0)
        .max_h(280.0)
        .scroll(ScrollSpec::default());
    for branch in &mgr.git_branches {
        let mut line = list_row(theme).child(
            text(branch.name.clone())
                .font(theme.detail)
                .color(theme.ink)
                .clamp_in_box(1)
                .grow(1.0),
        );
        let tag = if branch.is_current {
            Some("github_manager.git_current_badge")
        } else if branch.is_remote {
            Some("github_manager.git_remote_badge")
        } else {
            None
        };
        line = line.children(tag.map(|key| {
            text(i18n::tr(key))
                .font(theme.caption)
                .color(theme.muted)
                .shrink_by(0.0)
        }));
        if !branch.is_current {
            let source = branch.name.clone();
            line = line.child(
                Button::new(i18n::tr("github_manager.git_merge_into_current"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| {
                        access(s).manager.preview_local_merge(source.clone());
                    })
                    .build(&kit)
                    .key(format!("gh-mgr-git-merge-{}", branch.name)),
            );
            if !branch.is_remote {
                let name = branch.name.clone();
                line = line.child(
                    Button::new(i18n::tr("github_manager.git_delete_branch"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.confirm =
                                Some(PendingConfirm::DeleteBranch { name: name.clone() });
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-git-delete-{}", branch.name)),
                );
            }
        }
        list = list.child(line);
    }
    root.child(rune_kit::ScrollBar::scroll_bar(list, &kit))
}

fn merge_preview_card<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    access: F,
) -> Option<El>
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let preview = mgr.merge_preview.as_ref()?;
    let message = if preview.already_up_to_date {
        i18n::tr("github_manager.git_merge_up_to_date")
    } else if preview.clean {
        i18n::tr_fmt!(
            "github_manager.git_merge_clean",
            source => &preview.source,
            target => &preview.target
        )
    } else {
        i18n::tr_fmt!(
            "github_manager.git_merge_will_conflict",
            source => &preview.source,
            target => &preview.target,
            count => preview.conflicts.len(),
            files => preview.conflicts.join(", ")
        )
    };
    let message = crate::text_bounds::soft_break_unbreakable(&message);
    let callout = if preview.clean || preview.already_up_to_date {
        Callout::info()
    } else {
        Callout::warning()
    };
    let source = preview.source.clone();
    let can_merge = !preview.already_up_to_date;
    Some(
        col()
            .key("gh-mgr-merge-preview")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(callout.description(message).build(&kit))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(spacer())
                    .child(
                        Button::new(i18n::tr("github_manager.cancel"))
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut S| access(s).manager.merge_preview = None)
                            .build(&kit)
                            .key("gh-mgr-merge-cancel"),
                    )
                    .children(can_merge.then(|| {
                        Button::new(i18n::tr("github_manager.git_merge"))
                            .variant(ButtonVariant::Submit)
                            .control_size(ControlSize::Small)
                            .disabled(mgr.busy)
                            .on_press(move |s: &mut S| {
                                access(s).manager.merge_local_branch(source.clone());
                            })
                            .build(&kit)
                            .key("gh-mgr-merge-accept")
                    })),
            ),
    )
}

/// Recent commits, each with an undo that adds a new commit.
pub(super) fn history_panel<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let root = col()
        .key("gh-mgr-history")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(panel_header(
            i18n::tr("github_manager.git_history"),
            theme,
            access,
        ));
    if mgr.git_log.is_empty() {
        return root.child(crate::ui_kit::empty_state(
            "gh-mgr-history-empty",
            i18n::tr("github_manager.git_history_empty"),
            None,
            theme,
        ));
    }
    let can_revert = mgr.git_status.as_ref().is_some_and(|s| !s.is_merging);
    let mut list = col()
        .w_full()
        .gap(4.0)
        .max_h(360.0)
        .scroll(ScrollSpec::default());
    for commit in &mgr.git_log {
        let date: String = commit.date_iso.chars().take(10).collect();
        let sha = commit.sha.clone();
        let short_sha = commit.short_sha.clone();
        list = list.child(
            list_row(theme)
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
                            text(format!("{date} · {} · {}", commit.author, commit.short_sha))
                                .font(theme.caption)
                                .color(theme.muted)
                                .clamp_in_box(1),
                        ),
                )
                .child(
                    Button::new(i18n::tr("github_manager.git_revert"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy || !can_revert)
                        .on_press(move |s: &mut S| {
                            access(s).manager.confirm = Some(PendingConfirm::RevertCommit {
                                sha: sha.clone(),
                                short_sha: short_sha.clone(),
                            });
                        })
                        .build(&theme.kit())
                        .key(format!("gh-mgr-git-revert-{}", commit.short_sha)),
                ),
        );
    }
    root.child(rune_kit::ScrollBar::scroll_bar(list, &theme.kit()))
}

/// Previews a protected overwrite and asks before running it.
pub(super) fn overwrite_panel<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let Some(preview) = &mgr.overwrite_preview else {
        let message = if mgr.busy {
            i18n::tr("github_manager.loading")
        } else {
            i18n::tr("github_manager.sync_unreadable")
        };
        return col()
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(panel_header(
                i18n::tr("github_manager.sync_overwrite"),
                theme,
                access,
            ))
            .child(crate::ui_kit::empty_state(
                "gh-mgr-overwrite-pending",
                message,
                None,
                theme,
            ));
    };
    let to_local = preview.direction == OverwriteDirection::RemoteToLocal;
    let refused = to_local && preview.is_artifact_branch;
    let (title, warning) = if to_local {
        (
            i18n::tr("github_manager.sync_remote_to_local"),
            i18n::tr("github_manager.sync_confirm_remote_to_local"),
        )
    } else {
        (
            i18n::tr("github_manager.sync_local_to_remote"),
            i18n::tr("github_manager.sync_confirm_local_to_remote"),
        )
    };
    let mut root = col()
        .key("gh-mgr-danger-zone")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(panel_header(title.clone(), theme, access));
    root = root.child(if refused {
        Callout::danger()
            .role("alert")
            .description(i18n::tr("github_manager.sync_artifact_refused"))
            .build(&kit)
            .key("gh-mgr-artifact-refused")
    } else {
        Callout::warning().description(warning).build(&kit)
    });

    root = root.child(
        text(format!(
            "{} · {}",
            i18n::tr_fmt!(
                "github_manager.sync_affected_files",
                count => preview.affected_files.len()
            ),
            i18n::tr_fmt!(
                "github_manager.sync_discarded_commits",
                count => preview.discarded_commits.len()
            )
        ))
        .font(theme.label_sm)
        .color(theme.ink),
    );
    if !preview.affected_files.is_empty() {
        let mut list = crate::ui_kit::sunken_card(theme)
            .gap(2.0)
            .max_h(180.0)
            .scroll(ScrollSpec::default());
        for path in preview.affected_files.iter().take(MAX_LISTED_FILES) {
            list = list.child(
                text(path.clone())
                    .font(theme.detail)
                    .color(theme.muted)
                    .clamp_in_box(1),
            );
        }
        let hidden = preview
            .affected_files
            .len()
            .saturating_sub(MAX_LISTED_FILES);
        if hidden > 0 {
            list = list.child(
                text(i18n::tr_fmt!("github_manager.more_items", count => hidden))
                    .font(theme.detail)
                    .color(theme.muted),
            );
        }
        root = root.child(rune_kit::ScrollBar::scroll_bar(list, &kit));
    }
    if !to_local {
        let prompt = i18n::tr_fmt!(
            "github_manager.sync_type_branch_confirm",
            branch => &preview.branch
        );
        root = root.child(
            TextInput::new(&mgr.overwrite_confirm_branch)
                .label(prompt.clone())
                .placeholder(prompt)
                .width(None)
                .on_edit(move |s: &mut S| &mut access(s).manager.overwrite_confirm_branch)
                .build(&kit)
                .key("gh-mgr-overwrite-branch-input"),
        );
    }
    let mut actions = row().w_full().gap(8.0).child(spacer()).child(
        Button::new(i18n::tr("github_manager.cancel"))
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut S| {
                access(s).manager.show_sync_panel(SyncPanel::Changes);
            })
            .build(&kit)
            .key("gh-mgr-overwrite-cancel"),
    );
    if !refused {
        actions = actions.child(
            Button::new(title)
                .variant(ButtonVariant::Danger)
                .disabled(!mgr.can_execute_overwrite())
                .on_press(move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.execute_overwrite(svc);
                })
                .build(&kit)
                .key("gh-mgr-overwrite-execute"),
        );
    }
    root.child(actions)
}
