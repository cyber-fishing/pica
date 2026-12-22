use std::sync::Arc;

use pica_github::TreeEntryKind;
use rune::{El, ScrollSpec, Tx, col, row, text, text_input};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, SegmentedControl, TextInput,
};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::{Tone, action_chip};

use super::super::state::GitHubHostState;
use super::{PendingConfirm, RepoVisibilityFilter};

// ---------------------------------------------------------------------------
// Tab 2: Account-Wide All-Repos File & Document Manager
// ---------------------------------------------------------------------------

pub(super) fn tab_files_view<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;

    // Column 1: Account-wide repository list with search + visibility filter.
    let vis_labels = [
        "*".to_owned(),
        i18n::tr("github_manager.files_public_badge"),
        i18n::tr("github_manager.files_private_badge"),
    ];
    let mut repo_col = col()
        .w(210.0)
        .shrink_by(0.0)
        .gap(6.0)
        .child(
            text(i18n::tr("github_manager.files_select_repo"))
                .font(theme.label_sm)
                .color(theme.ink),
        )
        .child(
            TextInput::new(&mgr.repo_filter)
                .label(i18n::tr("github_manager.files_select_repo"))
                .placeholder(i18n::tr("github_manager.files_search_placeholder"))
                .width(None)
                .on_edit(move |s: &mut S| &mut access(s).manager.repo_filter)
                .build(&kit)
                .key("gh-mgr-repo-filter"),
        )
        .child(
            SegmentedControl::new(&vis_labels, Some(mgr.repo_visibility_filter.index()))
                .label(i18n::tr("github.visibility"))
                .width(None)
                .on_pick(move |s: &mut S, idx: usize, _: &mut Tx| {
                    access(s).manager.repo_visibility_filter =
                        RepoVisibilityFilter::from_index(idx);
                })
                .build(&kit)
                .key("gh-mgr-repo-vis-filter"),
        );

    let mut repo_list = col()
        .w_full()
        .gap(4.0)
        .max_h(330.0)
        .scroll(ScrollSpec::default());
    for (idx, repo) in mgr.filtered_repos() {
        let selected = mgr.selected_repo == Some(idx);
        let badge = if repo.private {
            i18n::tr("github_manager.files_private_badge")
        } else {
            i18n::tr("github_manager.files_public_badge")
        };
        let label = format!("{}/{}", repo.owner, repo.name);
        repo_list = repo_list.child(
            crate::ui_kit::button_base(format!("gh-mgr-repo-{idx}"), label.clone(), theme)
                .w_full()
                .px(8.0)
                .py(6.0)
                .radius(5.0)
                .gap(6.0)
                .center_y()
                .fill(if selected { theme.raised } else { theme.sunken })
                .on_press(move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.select_repo(idx, svc);
                })
                .child(
                    text(label)
                        .font(theme.caption_strong)
                        .color(theme.ink)
                        .clamp_in_box(1)
                        .grow(1.0),
                )
                .child(
                    Badge::new(badge)
                        .variant(if repo.private {
                            BadgeVariant::Accent
                        } else {
                            BadgeVariant::Subtle
                        })
                        .build(&kit),
                ),
        );
    }
    repo_col = repo_col.child(repo_list);

    // Column 2: Branch selector + file search + New File + file tree.
    let mut tree_col = col().w(230.0).shrink_by(0.0).gap(6.0);
    let mut branch_row = row().w_full().gap(4.0).flex_wrap().center_y().child(
        text(i18n::tr("github_manager.files_select_branch"))
            .font(theme.caption)
            .color(theme.muted),
    );
    for (bidx, branch) in mgr.branches.iter().take(6).enumerate() {
        let active = mgr.selected_branch.as_deref() == Some(branch.name.as_str());
        let bname = branch.name.clone();
        branch_row = branch_row.child(action_chip(
            format!("gh-mgr-branch-pick-{bidx}"),
            branch.name.clone(),
            if active { Tone::Accent } else { Tone::Subtle },
            active,
            mgr.busy,
            theme,
            move |s: &mut S| {
                let gh = access(s);
                let svc = Arc::clone(&gh.service);
                gh.manager.select_branch(bname.clone(), svc);
            },
        ));
    }
    tree_col = tree_col.child(branch_row).child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                TextInput::new(&mgr.file_search)
                    .label(i18n::tr("github_manager.files_search_placeholder"))
                    .placeholder(i18n::tr("github_manager.files_search_placeholder"))
                    .width(None)
                    .on_edit(move |s: &mut S| &mut access(s).manager.file_search)
                    .build(&kit)
                    .key("gh-mgr-file-search"),
            )
            .child(
                Button::new(i18n::tr("github_manager.files_new_file"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.selected_repo.is_none() || mgr.selected_branch.is_none())
                    .on_press(move |s: &mut S| access(s).manager.begin_new_file())
                    .build(&kit)
                    .key("gh-mgr-file-new"),
            ),
    );

    let filter = mgr.file_search.text.trim().to_ascii_lowercase();
    let blobs: Vec<&pica_github::TreeEntry> = mgr
        .tree
        .as_ref()
        .map(|t| {
            t.entries
                .iter()
                .filter(|e| {
                    e.kind == TreeEntryKind::Blob
                        && (filter.is_empty() || e.path.to_ascii_lowercase().contains(&filter))
                })
                .collect()
        })
        .unwrap_or_default();

    if blobs.is_empty() {
        tree_col = tree_col.child(
            crate::ui_kit::sunken_card(theme).child(
                text(i18n::tr("github_manager.files_empty"))
                    .font(theme.detail)
                    .color(theme.muted),
            ),
        );
    } else {
        let mut file_list = col()
            .w_full()
            .gap(3.0)
            .max_h(330.0)
            .scroll(ScrollSpec::default());
        for (fidx, entry) in blobs.iter().take(200).enumerate() {
            let selected = mgr.selected_file_path.as_deref() == Some(entry.path.as_str());
            let path = entry.path.clone();
            file_list = file_list.child(
                crate::ui_kit::button_base(format!("gh-mgr-tree-{fidx}"), path.clone(), theme)
                    .w_full()
                    .px(8.0)
                    .py(5.0)
                    .radius(5.0)
                    .fill(if selected { theme.raised } else { theme.sunken })
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        let svc = Arc::clone(&gh.service);
                        gh.manager.open_remote_file(path.clone(), svc);
                    })
                    .child(
                        text(entry.path.clone())
                            .font(theme.mono_sm)
                            .color(theme.ink)
                            .clamp_in_box(1),
                    ),
            );
        }
        tree_col = tree_col.child(file_list);
    }

    // Column 3: File editor / binary notice / commit controls.
    let mut editor_col = crate::ui_kit::sunken_card(theme)
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0);
    if mgr.new_file_mode {
        editor_col = editor_col.child(
            TextInput::new(&mgr.new_file_path)
                .label(i18n::tr("github_manager.files_new_file"))
                .placeholder(i18n::tr("github_manager.files_path_placeholder"))
                .width(None)
                .on_edit(move |s: &mut S| &mut access(s).manager.new_file_path)
                .build(&kit)
                .key("gh-mgr-new-file-path"),
        );
    } else if let Some(path) = &mgr.selected_file_path {
        editor_col = editor_col.child(
            text(path.clone())
                .font(theme.mono_sm)
                .color(theme.ink)
                .wrap_anywhere(),
        );
    }

    let is_binary = mgr.loaded_file.as_ref().is_some_and(|f| f.text().is_none());
    let editable = mgr.new_file_mode || (mgr.loaded_file.is_some() && !is_binary);

    if is_binary {
        editor_col = editor_col.child(
            Callout::info()
                .description(i18n::tr("github_manager.files_binary_notice"))
                .build(&kit),
        );
    } else if editable {
        let editor = text_input(&mgr.file_editor, theme.mono_sm)
            .key("gh-mgr-file-editor")
            .role("textbox")
            .label(i18n::tr("github_manager.tab_files"))
            .color(theme.ink)
            .caret(theme.accent, theme.selection)
            .w_full()
            .h(230.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(theme.canvas)
            .outline(1.0, 0.0, theme.rule)
            .focus_ring(1.5, 1.0, focus_color(theme))
            .scroll(ScrollSpec::default())
            .on_edit(move |s: &mut S| &mut access(s).manager.file_editor);
        editor_col = editor_col.child(editor).child(
            col()
                .gap(4.0)
                .child(
                    text(i18n::tr("github_manager.files_commit_message"))
                        .font(theme.caption)
                        .color(theme.muted),
                )
                .child(
                    TextInput::new(&mgr.file_commit_msg)
                        .label(i18n::tr("github_manager.files_commit_message"))
                        .placeholder(i18n::tr("github_manager.files_commit_placeholder"))
                        .width(None)
                        .on_edit(move |s: &mut S| &mut access(s).manager.file_commit_msg)
                        .build(&kit)
                        .key("gh-mgr-file-commit-msg"),
                ),
        );
    } else {
        editor_col = editor_col.child(
            text(i18n::tr("github_manager.files_empty"))
                .font(theme.detail)
                .color(theme.muted),
        );
    }

    let mut actions = row().w_full().gap(6.0).flex_wrap();
    if editable {
        actions = actions.child(
            Button::new(i18n::tr("github_manager.files_save"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(mgr.busy)
                .on_press(move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.save_remote_file(svc);
                })
                .build(&kit)
                .key("gh-mgr-file-save"),
        );
    }
    if mgr.loaded_file.is_some() {
        actions = actions.child(
            Button::new(i18n::tr("github_manager.files_download"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(mgr.busy || mgr.local_target.is_none())
                .on_press(move |s: &mut S| access(s).manager.download_loaded_file())
                .build(&kit)
                .key("gh-mgr-file-download"),
        );
        if let (Some(repo), Some(branch), Some(loaded)) = (
            mgr.selected_repo(),
            mgr.selected_branch.as_ref(),
            mgr.loaded_file.as_ref(),
        ) {
            let owner = repo.owner.clone();
            let name = repo.name.clone();
            let branch = branch.clone();
            let path = loaded.path.clone();
            let sha = loaded.sha.clone();
            actions = actions.child(
                Button::new(i18n::tr("github_manager.files_delete"))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| {
                        access(s).manager.confirm = Some(PendingConfirm::DeleteRepoFile {
                            owner: owner.clone(),
                            name: name.clone(),
                            branch: branch.clone(),
                            path: path.clone(),
                            sha: sha.clone(),
                        });
                    })
                    .build(&kit)
                    .key("gh-mgr-file-delete"),
            );
        }
    }
    editor_col = editor_col.child(actions);

    row()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(repo_col)
        .child(tree_col)
        .child(editor_col)
}
