use std::path::PathBuf;
use std::sync::Arc;

use pica_git::{FileChangeKind, OverwriteDirection};
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, TextInput};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip};

use super::super::repo_link::folder_name;
use super::super::state::GitHubHostState;

// ---------------------------------------------------------------------------
// Shared Multi-Workspace / Any-Folder Local Target Selector (Tab 3 & Tab 4)
// ---------------------------------------------------------------------------

pub(super) fn local_target_selector_view<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let mut bar = crate::ui_kit::sunken_card(theme).gap(6.0);

    let known: Vec<PathBuf> = mgr
        .context
        .as_ref()
        .map(|c| c.known_workspaces.clone())
        .unwrap_or_default();
    if !known.is_empty() {
        let mut chips = row().w_full().gap(6.0).flex_wrap().center_y().child(
            text(i18n::tr("welcome.recent_workspaces_title"))
                .font(theme.caption)
                .color(theme.muted),
        );
        for (idx, path) in known.into_iter().take(6).enumerate() {
            let active = mgr.local_target.as_ref() == Some(&path);
            let label = folder_name(&path);
            chips = chips.child(action_chip(
                format!("gh-mgr-local-ws-{idx}"),
                label,
                if active { Tone::Accent } else { Tone::Subtle },
                active,
                mgr.busy,
                theme,
                move |s: &mut S| access(s).manager.select_local_target(path.clone()),
            ));
        }
        bar = bar.child(chips);
    }

    bar.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                TextInput::new(&mgr.local_path_input)
                    .label(i18n::tr("menu.open_folder"))
                    .placeholder(i18n::tr("menu.open_folder"))
                    .width(None)
                    .on_edit(move |s: &mut S| &mut access(s).manager.local_path_input)
                    .on_submit(move |s: &mut S, _: &mut Tx| {
                        access(s).manager.apply_local_path_input();
                    })
                    .build(&kit)
                    .key("gh-mgr-local-path-input"),
            )
            .child(
                Button::new(i18n::tr("github_manager.git_checkout"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| access(s).manager.apply_local_path_input())
                    .build(&kit)
                    .key("gh-mgr-local-path-apply"),
            ),
    )
}

// ---------------------------------------------------------------------------
// Tab 3: Sync & Protected Overwrite
// ---------------------------------------------------------------------------

pub(super) fn tab_sync_view<S: 'static, F>(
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
    let Some(status) = mgr.git_status.as_ref() else {
        return root.child(
            text(i18n::tr("github_manager.loading"))
                .font(theme.detail)
                .color(theme.muted),
        );
    };

    // Status summary & normal sync controls.
    let branch_label = status.branch.clone().unwrap_or_else(|| "HEAD".to_owned());
    let remote_label = status.remote_name.clone().unwrap_or_else(|| "—".to_owned());
    let mut status_bar = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .flex_wrap()
        .child(
            text(format!(
                "{}: {branch_label}",
                i18n::tr("github_manager.sync_branch")
            ))
            .font(theme.ui_strong)
            .color(theme.ink),
        )
        .child(
            text(format!(
                "{}: {remote_label}",
                i18n::tr("github_manager.sync_remote")
            ))
            .font(theme.detail)
            .color(theme.muted),
        )
        .child(
            Badge::new(i18n::tr_fmt!("github_manager.sync_ahead", count => status.ahead))
                .variant(if status.ahead > 0 {
                    BadgeVariant::Accent
                } else {
                    BadgeVariant::Subtle
                })
                .build(&kit),
        )
        .child(
            Badge::new(i18n::tr_fmt!("github_manager.sync_behind", count => status.behind))
                .variant(if status.behind > 0 {
                    BadgeVariant::Accent
                } else {
                    BadgeVariant::Subtle
                })
                .build(&kit),
        )
        .child(spacer())
        .child(
            Button::new(i18n::tr("github_manager.sync_fetch"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(mgr.busy || status.remote_name.is_none())
                .on_press(move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.fetch_local(svc);
                })
                .build(&kit)
                .key("gh-mgr-sync-fetch"),
        )
        .child(
            Button::new(i18n::tr("github_manager.sync_pull"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(mgr.busy || status.remote_name.is_none() || status.branch.is_none())
                .on_press(move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.pull_local(svc);
                })
                .build(&kit)
                .key("gh-mgr-sync-pull"),
        );
    if status.files.is_empty() {
        status_bar = status_bar.child(
            Badge::new(i18n::tr("github_manager.sync_clean"))
                .variant(BadgeVariant::Subtle)
                .build(&kit),
        );
    }

    let commit_bar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&mgr.sync_commit_msg)
                .label(i18n::tr("github_manager.sync_commit_placeholder"))
                .placeholder(i18n::tr("github_manager.sync_commit_placeholder"))
                .width(None)
                .on_edit(move |s: &mut S| &mut access(s).manager.sync_commit_msg)
                .build(&kit)
                .key("gh-mgr-sync-commit-msg"),
        )
        .child(
            Button::new(i18n::tr("github_manager.sync_commit_push"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(
                    mgr.busy
                        || status.branch.is_none()
                        || (status.files.is_empty() && status.ahead == 0),
                )
                .on_press(move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.commit_and_push_local(svc);
                })
                .build(&kit)
                .key("gh-mgr-sync-commit-push"),
        );

    root = root.child(
        crate::ui_kit::sunken_card(theme)
            .gap(8.0)
            .child(status_bar)
            .child(commit_bar),
    );

    // Changed files list + Diff preview.
    let mut files_pane = col().w(260.0).shrink_by(0.0).gap(4.0).child(
        text(i18n::tr("github_manager.sync_changed_files"))
            .font(theme.label_sm)
            .color(theme.ink),
    );
    if status.files.is_empty() {
        files_pane = files_pane.child(
            text(i18n::tr("github_manager.sync_clean"))
                .font(theme.detail)
                .color(theme.muted),
        );
    } else {
        let mut list = col()
            .w_full()
            .gap(3.0)
            .max_h(180.0)
            .scroll(ScrollSpec::default());
        for (idx, file) in status.files.iter().enumerate() {
            let selected = mgr.selected_diff_file.as_deref() == Some(file.path.as_str());
            let tag = change_tag(file.staged.or(file.unstaged), file.conflicted);
            let path = file.path.clone();
            let staged_only = file.unstaged.is_none() && file.staged.is_some();
            list = list.child(
                crate::ui_kit::button_base(format!("gh-mgr-diff-file-{idx}"), path.clone(), theme)
                    .w_full()
                    .px(8.0)
                    .py(4.0)
                    .radius(5.0)
                    .gap(6.0)
                    .center_y()
                    .fill(if selected { theme.raised } else { theme.sunken })
                    .on_press(move |s: &mut S| {
                        access(s)
                            .manager
                            .load_diff_for_file(path.clone(), staged_only);
                    })
                    .child(text(tag).font(theme.mono_xs).color(theme.accent))
                    .child(
                        text(file.path.clone())
                            .font(theme.mono_sm)
                            .color(theme.ink)
                            .clamp_in_box(1),
                    ),
            );
        }
        files_pane = files_pane.child(list);
    }

    let diff_text = mgr
        .diff_preview
        .as_deref()
        .filter(|d| !d.is_empty())
        .unwrap_or("—");
    let diff_pane = crate::ui_kit::sunken_card(theme)
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(i18n::tr("github_manager.sync_diff_title"))
                .font(theme.label_sm)
                .color(theme.ink),
        )
        .child(
            col()
                .w_full()
                .h(160.0)
                .px(8.0)
                .py(6.0)
                .radius(5.0)
                .fill(theme.canvas)
                .scroll(ScrollSpec::default())
                .child(
                    text(diff_text.to_owned())
                        .font(theme.mono_xs)
                        .color(theme.ink)
                        .wrap_anywhere(),
                ),
        );
    root = root.child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(files_pane)
            .child(diff_pane),
    );

    // Distinct Protected Overwrite Danger Zone.
    let mut danger = crate::ui_kit::sunken_card(theme)
        .key("gh-mgr-danger-zone")
        .gap(8.0)
        .child(
            text(i18n::tr("github_manager.sync_danger_zone"))
                .font(theme.heading_sm)
                .color(theme.error),
        )
        .child(
            text(i18n::tr("github_manager.sync_danger_hint"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(
            row()
                .gap(8.0)
                .flex_wrap()
                .child(
                    Button::new(format!(
                        "{} · {}",
                        i18n::tr("github_manager.sync_preview_overwrite"),
                        i18n::tr("github_manager.sync_remote_to_local")
                    ))
                    .variant(ButtonVariant::Warning)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy || status.remote_name.is_none() || status.branch.is_none())
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        let svc = Arc::clone(&gh.service);
                        gh.manager
                            .preview_overwrite(OverwriteDirection::RemoteToLocal, svc);
                    })
                    .build(&kit)
                    .key("gh-mgr-preview-remote-to-local"),
                )
                .child(
                    Button::new(format!(
                        "{} · {}",
                        i18n::tr("github_manager.sync_preview_overwrite"),
                        i18n::tr("github_manager.sync_local_to_remote")
                    ))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy || status.remote_name.is_none() || status.branch.is_none())
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        let svc = Arc::clone(&gh.service);
                        gh.manager
                            .preview_overwrite(OverwriteDirection::LocalToRemote, svc);
                    })
                    .build(&kit)
                    .key("gh-mgr-preview-local-to-remote"),
                ),
        );

    if let Some(preview) = &mgr.overwrite_preview {
        let mut pcard = col().w_full().gap(6.0);
        pcard = pcard.child(
            row()
                .gap(8.0)
                .flex_wrap()
                .child(
                    Badge::new(i18n::tr_fmt!(
                        "github_manager.sync_affected_files",
                        count => preview.affected_files.len()
                    ))
                    .variant(BadgeVariant::Subtle)
                    .build(&kit),
                )
                .child(
                    Badge::new(i18n::tr_fmt!(
                        "github_manager.sync_discarded_commits",
                        count => preview.discarded_commits.len()
                    ))
                    .variant(BadgeVariant::Accent)
                    .build(&kit),
                ),
        );

        match preview.direction {
            OverwriteDirection::RemoteToLocal => {
                if preview.is_artifact_branch {
                    pcard = pcard.child(
                        Callout::danger()
                            .role("alert")
                            .description(i18n::tr("github_manager.sync_artifact_refused"))
                            .build(&kit)
                            .key("gh-mgr-artifact-refused"),
                    );
                } else {
                    pcard = pcard.child(
                        Callout::warning()
                            .description(i18n::tr("github_manager.sync_confirm_remote_to_local"))
                            .build(&kit),
                    );
                }
            }
            OverwriteDirection::LocalToRemote => {
                pcard = pcard
                    .child(
                        Callout::danger()
                            .description(i18n::tr("github_manager.sync_confirm_local_to_remote"))
                            .build(&kit),
                    )
                    .child(
                        TextInput::new(&mgr.overwrite_confirm_branch)
                            .label(i18n::tr_fmt!(
                                "github_manager.sync_type_branch_confirm",
                                branch => &preview.branch
                            ))
                            .placeholder(i18n::tr_fmt!(
                                "github_manager.sync_type_branch_confirm",
                                branch => &preview.branch
                            ))
                            .width(None)
                            .on_edit(move |s: &mut S| {
                                &mut access(s).manager.overwrite_confirm_branch
                            })
                            .build(&kit)
                            .key("gh-mgr-overwrite-branch-input"),
                    );
            }
        }

        let can_exec = mgr.can_execute_overwrite();
        pcard = pcard.child(
            row()
                .gap(8.0)
                .child(
                    Button::new(i18n::tr("github_manager.cancel"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S| {
                            access(s).manager.overwrite_preview = None;
                        })
                        .build(&kit)
                        .key("gh-mgr-overwrite-cancel"),
                )
                .child(
                    Button::new(i18n::tr("github_manager.execute"))
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .disabled(!can_exec)
                        .on_press(move |s: &mut S| {
                            let gh = access(s);
                            let svc = Arc::clone(&gh.service);
                            gh.manager.execute_overwrite(svc);
                        })
                        .build(&kit)
                        .key("gh-mgr-overwrite-execute"),
                ),
        );
        danger = danger.child(pcard);
    }

    root.child(danger)
}

fn change_tag(kind: Option<FileChangeKind>, conflicted: bool) -> &'static str {
    if conflicted {
        return "!";
    }
    match kind {
        Some(FileChangeKind::Added) => "A",
        Some(FileChangeKind::Deleted) => "D",
        Some(FileChangeKind::Renamed) => "R",
        Some(FileChangeKind::Untracked) => "?",
        Some(FileChangeKind::Conflicted) => "!",
        Some(FileChangeKind::Modified) | None => "M",
    }
}
