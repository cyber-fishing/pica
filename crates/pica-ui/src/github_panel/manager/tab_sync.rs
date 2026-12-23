use std::sync::Arc;

use pica_git::{FileChange, FileChangeKind, WorkspaceGitStatus};
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Checkbox, TextInput};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;

use super::super::state::{GitHubHostAction, GitHubHostState};
use super::sync_panels::{branches_panel, conflicts_card, history_panel, overwrite_panel};
use super::sync_toolbar::toolbar;
use super::widgets::beside_button;
use super::{SyncPanel, SyncPrimary};

/// Diff lines rendered at once.
const MAX_DIFF_LINES: usize = 400;

/// The Sync tab: folder and its repository on top, then changes, message, and one
/// primary action.
pub(super) fn tab_sync_view<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    popups: &mut Vec<El>,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let root = col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(toolbar(host, theme, popups, access))
        .child(
            text(i18n::tr("github_manager.sync_explain"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere()
                .key("gh-mgr-sync-explain"),
        );

    if mgr.local_target.is_none() {
        return root.child(crate::ui_kit::empty_state(
            "gh-mgr-sync-no-folder",
            i18n::tr("github_manager.sync_choose_folder"),
            None,
            theme,
        ));
    }
    if mgr.is_git_repo == Some(false) {
        return root.child(connect_view(
            host,
            i18n::tr("github_manager.sync_not_git_repo"),
            theme,
            access,
        ));
    }
    let Some(status) = mgr.git_status.as_ref() else {
        let message = if mgr.git_loading {
            i18n::tr("github_manager.loading")
        } else {
            i18n::tr("github_manager.sync_unreadable")
        };
        return root.child(crate::ui_kit::empty_state(
            "gh-mgr-sync-pending",
            message,
            None,
            theme,
        ));
    };

    match mgr.sync_panel {
        SyncPanel::Changes => root.child(changes_panel(host, status, theme, access)),
        SyncPanel::Branches => root.child(branches_panel(host, theme, access)),
        SyncPanel::History => root.child(history_panel(host, theme, access)),
        SyncPanel::Overwrite => root.child(overwrite_panel(host, theme, access)),
    }
}

/// Shown while the folder has no repository, or its repository no remote.
fn connect_view<S: 'static, F>(
    host: &GitHubHostState,
    heading: String,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let can_create = host.manager.target_is_active_workspace();
    let hint = if can_create {
        i18n::tr("github_manager.sync_connect_hint")
    } else {
        i18n::tr("github_manager.sync_connect_open_first")
    };
    let view = col()
        .w_full()
        .min_w(0.0)
        .items_start()
        .child(crate::ui_kit::empty_state(
            "gh-mgr-sync-connect",
            heading,
            Some(hint),
            theme,
        ));
    if !can_create {
        return view;
    }
    view.child(
        row().px(16.0).child(
            Button::new(i18n::tr("github.create_repository"))
                .variant(ButtonVariant::Submit)
                .on_press(move |s: &mut S| {
                    // Signs in first when needed, then continues to the form.
                    access(s)
                        .actions
                        .push(GitHubHostAction::OpenCreateRepoRequested);
                })
                .build(&theme.kit())
                .key("gh-mgr-create-repo"),
        ),
    )
}

fn changes_panel<S: 'static, F>(
    host: &GitHubHostState,
    status: &WorkspaceGitStatus,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let primary = mgr.sync_primary();
    let mut root = col().w_full().min_w(0.0).gap(12.0);

    if status.has_conflicts {
        return root.child(conflicts_card(host, status, theme, access));
    }
    if status.files.is_empty() && !status.is_merging {
        if primary == SyncPrimary::NoRemote {
            return root.child(connect_view(
                host,
                i18n::tr("github_manager.sync_no_remote"),
                theme,
                access,
            ));
        }
        let heading = if primary == SyncPrimary::UpToDate {
            i18n::tr("github_manager.sync_up_to_date")
        } else {
            i18n::tr("github_manager.sync_clean")
        };
        return root.child(
            row()
                .w_full()
                .min_w(0.0)
                .center_y()
                .gap(12.0)
                .child(
                    crate::ui_kit::empty_state(
                        "gh-mgr-sync-clean",
                        heading,
                        pending_summary(status, primary),
                        theme,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .children(primary_button(host, primary, theme, access)),
        );
    }

    if !status.files.is_empty() {
        root = root.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(12.0)
                .child(files_list(host, status, theme, access))
                .child(diff_view(host, theme)),
        );
    }
    if let Some(summary) = pending_summary(status, primary) {
        root = root.child(
            text(summary)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let mut action_row = row().w_full().min_w(0.0).center_y().gap(8.0);
    if matches!(primary, SyncPrimary::Commit { .. }) {
        action_row = action_row.child(beside_button(
            TextInput::new(&mgr.sync_commit_msg)
                .label(i18n::tr("github_manager.sync_message"))
                .placeholder(i18n::tr_fmt!(
                    "github_manager.sync_message_hint",
                    message => &mgr.default_commit_message()
                ))
                .width(None)
                .on_edit(move |s: &mut S| &mut access(s).manager.sync_commit_msg)
                .on_submit(move |s: &mut S, _: &mut Tx| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.run_sync_primary(svc);
                })
                .build(&theme.kit())
                .key("gh-mgr-sync-commit-msg"),
        ));
    } else {
        action_row = action_row.child(spacer());
    }
    root.child(action_row.children(primary_button(host, primary, theme, access)))
}

/// Plain-language sync state besides the file list, if there is any.
fn pending_summary(status: &WorkspaceGitStatus, primary: SyncPrimary) -> Option<String> {
    let mut parts = Vec::new();
    if status.behind > 0 {
        parts.push(i18n::tr_fmt!("github_manager.sync_behind", count => status.behind));
    }
    if status.ahead > 0 {
        parts.push(i18n::tr_fmt!("github_manager.sync_ahead", count => status.ahead));
    }
    match primary {
        SyncPrimary::Commit { push: false } if status.behind > 0 => {
            parts.push(i18n::tr("github_manager.sync_commit_then_pull"));
        }
        SyncPrimary::Commit { push: false } => {
            parts.push(i18n::tr("github_manager.sync_no_remote"));
        }
        SyncPrimary::NoBranch => parts.push(i18n::tr("github_manager.sync_no_branch_hint")),
        SyncPrimary::Push if status.ahead == 0 => {
            parts.push(i18n::tr("github_manager.sync_unpublished_branch"));
        }
        _ => {}
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn primary_button<S: 'static, F>(
    host: &GitHubHostState,
    primary: SyncPrimary,
    theme: WorkbenchTheme,
    access: F,
) -> Option<El>
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let label = match primary {
        SyncPrimary::Commit { push: true } => i18n::tr("github_manager.sync_commit_push"),
        SyncPrimary::Commit { push: false } => i18n::tr("github_manager.sync_commit"),
        SyncPrimary::Pull => i18n::tr("github_manager.sync_pull"),
        SyncPrimary::Push => i18n::tr("github_manager.sync_push"),
        SyncPrimary::UpToDate
        | SyncPrimary::ResolveConflicts
        | SyncPrimary::NoRemote
        | SyncPrimary::NoBranch => return None,
    };
    Some(
        Button::new(label)
            .variant(ButtonVariant::Submit)
            .disabled(mgr.busy || mgr.git_loading)
            .on_press(move |s: &mut S| {
                let gh = access(s);
                let svc = Arc::clone(&gh.service);
                gh.manager.run_sync_primary(svc);
            })
            .build(&theme.kit())
            .key("gh-mgr-sync-primary"),
    )
}

fn files_list<S: 'static, F>(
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
    let total = status.files.len();
    let chosen = mgr.included_files().count();
    let mut pane = col().w(320.0).shrink_by(0.0).gap(6.0);

    let summary = i18n::tr_fmt!(
        "github_manager.sync_selected_files",
        chosen => chosen,
        total => total
    );
    // A merge is always committed as a whole, so there is nothing to choose.
    pane = pane.child(if status.is_merging {
        text(summary).font(theme.label_sm).color(theme.ink)
    } else {
        Checkbox::new(chosen == total)
            .indeterminate(chosen > 0 && chosen < total)
            .label(summary)
            .on_toggle(move |s: &mut S| access(s).manager.toggle_all_included())
            .build(&kit)
            .key("gh-mgr-sync-all")
    });

    let mut list = col()
        .key("gh-mgr-sync-files")
        .w_full()
        .gap(2.0)
        .max_h(280.0)
        .scroll(ScrollSpec::default());
    for file in &status.files {
        list = list.child(file_row(host, file, status.is_merging, theme, access));
    }
    pane.child(rune_kit::ScrollBar::scroll_bar(list, &theme.kit()))
}

fn file_row<S: 'static, F>(
    host: &GitHubHostState,
    file: &FileChange,
    merging: bool,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let selected = mgr.selected_diff_file.as_deref() == Some(file.path.as_str());
    let staged_only = file.unstaged.is_none() && file.staged.is_some();
    let diff_path = file.path.clone();
    let kind = change_label(file);
    let mut line = row()
        .key(format!("gh-mgr-file-line-{}", file.path))
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0);
    if !merging {
        let toggle_path = file.path.clone();
        line = line.child(
            Checkbox::new(!mgr.sync_excluded.contains(&file.path))
                .label(i18n::tr_fmt!("github_manager.sync_include_file", path => &file.path))
                .hide_label()
                .on_toggle(move |s: &mut S| access(s).manager.toggle_included(&toggle_path))
                .build(&theme.kit())
                .key(format!("gh-mgr-include-{}", file.path)),
        );
    }
    line.child(
        crate::ui_kit::button_base(
            format!("gh-mgr-diff-{}", file.path),
            format!("{} {kind}", file.path),
            theme,
        )
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(5.0)
        .radius(5.0)
        .gap(8.0)
        .center_y()
        .fill(if selected {
            theme.selection
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut S| {
            access(s)
                .manager
                .load_diff_for_file(diff_path.clone(), staged_only);
        })
        .child(
            text(file.path.clone())
                .font(theme.detail)
                .color(theme.ink)
                .clamp_in_box(1)
                .grow(1.0),
        )
        .child(
            text(kind)
                .font(theme.caption)
                .color(if file.conflicted {
                    theme.error
                } else {
                    theme.muted
                })
                .shrink_by(0.0),
        ),
    )
}

fn diff_view(host: &GitHubHostState, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let mgr = &host.manager;
    let pane = crate::ui_kit::sunken_card(theme)
        .key("gh-mgr-diff")
        .grow(1.0)
        .w(0.0)
        .h(308.0)
        .gap(0.0)
        .scroll(ScrollSpec::default());
    let note = |message: String| {
        text(message)
            .font(theme.detail)
            .color(theme.muted)
            .wrap_anywhere()
    };
    let Some(diff) = mgr.diff_preview.as_deref() else {
        return rune_kit::ScrollBar::scroll_bar(
            pane.child(note(i18n::tr("github_manager.loading"))),
            &kit,
        );
    };
    let deleted = mgr.selected_change().is_some_and(|file| {
        !file.conflicted && file.staged.or(file.unstaged) == Some(FileChangeKind::Deleted)
    });
    let pane = pane
        .children(deleted.then(|| {
            note(i18n::tr("github_manager.sync_deleted_note")).key("gh-mgr-deleted-note")
        }));
    // `git diff` headers only repeat the file name shown in the list.
    let body = diff.find("\n@@").map_or(diff, |at| &diff[at + 1..]);
    if body.trim().is_empty() {
        return rune_kit::ScrollBar::scroll_bar(
            pane.child(note(i18n::tr("github_manager.sync_diff_empty"))),
            &kit,
        );
    }
    let mut lines = col().w_full().min_w(0.0);
    for line in body.lines().take(MAX_DIFF_LINES) {
        let color = match line.as_bytes().first() {
            Some(b'+') => theme.saved,
            Some(b'-') => theme.error,
            Some(b'@') => theme.muted,
            _ => theme.ink,
        };
        lines = lines.child(
            text(line.to_owned())
                .font(theme.mono_xs)
                .color(color)
                .wrap_anywhere(),
        );
    }
    let hidden = body.lines().count().saturating_sub(MAX_DIFF_LINES);
    if hidden > 0 {
        lines = lines.child(note(
            i18n::tr_fmt!("github_manager.sync_diff_more", count => hidden),
        ));
    }
    rune_kit::ScrollBar::scroll_bar(pane.child(lines), &kit)
}

fn change_label(file: &FileChange) -> String {
    if file.conflicted {
        return i18n::tr("github_manager.change_conflicted");
    }
    match file.staged.or(file.unstaged) {
        Some(FileChangeKind::Added | FileChangeKind::Untracked) => {
            i18n::tr("github_manager.change_added")
        }
        Some(FileChangeKind::Deleted) => i18n::tr("github_manager.change_deleted"),
        Some(FileChangeKind::Renamed) => i18n::tr("github_manager.change_renamed"),
        Some(FileChangeKind::Conflicted) => i18n::tr("github_manager.change_conflicted"),
        Some(FileChangeKind::Modified) | None => i18n::tr("github_manager.change_modified"),
    }
}
