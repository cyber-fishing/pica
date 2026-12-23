use std::sync::Arc;

use pica_github::TreeEntryKind;
use rune::{El, ScrollSpec, col, icon, row, spacer, text, text_input};
use rune_kit::{
    Button, ButtonVariant, Callout, ComboboxOption, ControlSize, IconButton, IconButtonVariant,
    TextInput, glyphs,
};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, focus_color};

use super::super::state::GitHubHostState;
use super::PendingConfirm;
use super::file_tree::{TreeRow, visible_rows};
use super::widgets::{Picker, beside_button, picker_view};

/// The Repository Files tab: repository and branch on top, folder tree on the
/// left, one file on the right.
pub(super) fn tab_files_view<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    popups: &mut Vec<El>,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;

    let repo_options: Vec<ComboboxOption> = mgr
        .repos
        .iter()
        .map(|repo| {
            let slug = format!("{}/{}", repo.owner, repo.name);
            ComboboxOption::new(slug.clone(), slug).detail(if repo.private {
                i18n::tr("github_manager.files_private_badge")
            } else {
                String::new()
            })
        })
        .collect();
    let current_repo = mgr
        .selected_repo()
        .map(|repo| format!("{}/{}", repo.owner, repo.name));
    let repo_picker = picker_view(
        Picker {
            key: "gh-mgr-repo",
            label: i18n::tr("github_manager.files_select_repo"),
            placeholder: i18n::tr("github_manager.files_select_repo"),
            width: 300.0,
            state: &mgr.repo_picker,
            options: &repo_options,
            current: current_repo.as_deref(),
            disabled: mgr.busy,
        },
        &kit,
        popups,
        access,
        |m| &mut m.repo_picker,
        |h, id| {
            let found = h
                .manager
                .repos
                .iter()
                .position(|r| format!("{}/{}", r.owner, r.name) == id);
            if let Some(index) = found
                && h.manager.selected_repo != Some(index)
            {
                let svc = Arc::clone(&h.service);
                h.manager.select_repo(index, svc);
            }
        },
    );
    let branch_options: Vec<ComboboxOption> = mgr
        .branches
        .iter()
        .map(|b| ComboboxOption::new(b.name.clone(), b.name.clone()))
        .collect();
    let branch_picker = picker_view(
        Picker {
            key: "gh-mgr-repo-branch",
            label: i18n::tr("github_manager.files_select_branch"),
            placeholder: i18n::tr("github_manager.files_select_branch"),
            width: 180.0,
            state: &mgr.repo_branch_picker,
            options: &branch_options,
            current: mgr.selected_branch.as_deref(),
            disabled: mgr.busy || mgr.branches.is_empty(),
        },
        &kit,
        popups,
        access,
        |m| &mut m.repo_branch_picker,
        |h, id| {
            if h.manager.selected_branch.as_deref() != Some(id) {
                let svc = Arc::clone(&h.service);
                h.manager.select_branch(id.to_owned(), svc);
            }
        },
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .center_y()
                .gap(6.0)
                .child(repo_picker)
                .child(branch_picker),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(12.0)
                .child(tree_pane(host, theme, access))
                .child(file_pane(host, theme, access)),
        )
}

fn tree_pane<S: 'static, F>(host: &GitHubHostState, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let new_file = i18n::tr("github_manager.files_new_file");
    let pane = col().w(280.0).shrink_by(0.0).gap(6.0).child(
        row()
            .w_full()
            .gap(4.0)
            .center_y()
            .child(beside_button(
                TextInput::new(&mgr.file_search)
                    .label(i18n::tr("github_manager.files_search_placeholder"))
                    .placeholder(i18n::tr("github_manager.files_search_placeholder"))
                    .width(None)
                    .on_edit(move |s: &mut S| &mut access(s).manager.file_search)
                    .build(&kit)
                    .key("gh-mgr-file-search"),
            ))
            .child(
                IconButton::new(&glyphs::PLUS)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Regular)
                    .label(new_file.clone())
                    .help(new_file)
                    .disabled(mgr.busy || mgr.selected_branch.is_none())
                    .on_press(move |s: &mut S| access(s).manager.begin_new_file())
                    .build(&kit)
                    .key("gh-mgr-file-new"),
            ),
    );
    let Some(tree) = &mgr.tree else {
        let message = if mgr.files_loading || mgr.repos_loading {
            i18n::tr("github_manager.loading")
        } else {
            i18n::tr("github_manager.files_empty")
        };
        return pane.child(crate::ui_kit::empty_state(
            "gh-mgr-tree-pending",
            message,
            None,
            theme,
        ));
    };
    let files = tree
        .entries
        .iter()
        .filter(|e| e.kind == TreeEntryKind::Blob)
        .map(|e| e.path.as_str());
    let (rows, hidden) = visible_rows(files, &mgr.expanded_dirs, &mgr.file_search.text);
    if rows.is_empty() {
        return pane.child(crate::ui_kit::empty_state(
            "gh-mgr-tree-empty",
            i18n::tr("github_manager.files_empty"),
            None,
            theme,
        ));
    }
    let mut list = col()
        .key("gh-mgr-tree")
        .w_full()
        .gap(1.0)
        .max_h(360.0)
        .scroll(ScrollSpec::default());
    for entry in rows {
        let selected =
            entry.folder.is_none() && mgr.selected_file_path.as_deref() == Some(&entry.path);
        list = list.child(tree_row(entry, selected, theme, access));
    }
    let note = |message: String| {
        text(message)
            .font(theme.caption)
            .color(theme.muted)
            .wrap_anywhere()
    };
    pane.child(rune_kit::ScrollBar::scroll_bar(list, &theme.kit()))
        .children(
            (hidden > 0).then(|| note(i18n::tr_fmt!("github_manager.files_more", count => hidden))),
        )
        .children(
            tree.truncated
                .then(|| note(i18n::tr("github_manager.files_truncated"))),
        )
}

fn tree_row<S: 'static, F>(entry: TreeRow, selected: bool, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let glyph = match entry.folder {
        Some(true) => &glyphs::FOLDER_OPEN,
        Some(false) => &glyphs::FOLDER,
        None => &glyphs::FILE_TEXT,
    };
    let is_folder = entry.folder.is_some();
    let path = entry.path.clone();
    let mut line =
        crate::ui_kit::button_base(format!("gh-mgr-tree-{}", entry.path), entry.path, theme)
            .w_full()
            .min_w(0.0)
            .pl(8.0 + entry.depth as f32 * 14.0)
            .pr(8.0)
            .py(4.0)
            .radius(5.0)
            .gap(6.0)
            .center_y()
            .fill(if selected {
                theme.selection
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut S| {
                let gh = access(s);
                if is_folder {
                    gh.manager.toggle_dir(&path);
                } else {
                    let svc = Arc::clone(&gh.service);
                    gh.manager.open_remote_file(path.clone(), svc);
                }
            });
    if let Some(open) = entry.folder {
        line = line.expanded(open);
    }
    line.child(icon(glyph, 14.0).color(theme.muted)).child(
        text(entry.name)
            .font(theme.detail)
            .color(theme.ink)
            .clamp_in_box(1)
            .grow(1.0),
    )
}

fn file_pane<S: 'static, F>(host: &GitHubHostState, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let mut pane = col().grow(1.0).w(0.0).min_w(0.0).gap(8.0);

    if !mgr.new_file_mode && mgr.loaded_file.is_none() {
        let message = if mgr.selected_file_path.is_some() && mgr.files_loading {
            i18n::tr("github_manager.loading")
        } else {
            i18n::tr("github_manager.files_pick")
        };
        return pane.child(crate::ui_kit::empty_state(
            "gh-mgr-file-none",
            message,
            None,
            theme,
        ));
    }

    let dirty = mgr.draft_dirty();
    if mgr.new_file_mode {
        pane = pane.child(
            TextInput::new(&mgr.new_file_path)
                .label(i18n::tr("github_manager.files_path_label"))
                .placeholder(i18n::tr("github_manager.files_path_placeholder"))
                .width(None)
                .on_edit(move |s: &mut S| &mut access(s).manager.new_file_path)
                .build(&kit)
                .key("gh-mgr-new-file-path"),
        );
    }
    if let Some(loaded) = &mgr.loaded_file {
        pane = pane.child(loaded_file_header(host, loaded, dirty, theme, access));
    }

    let is_binary = mgr.loaded_file.as_ref().is_some_and(|f| f.text().is_none());
    if is_binary {
        return pane.child(
            Callout::info()
                .description(i18n::tr("github_manager.files_binary_notice"))
                .build(&kit),
        );
    }
    let editor = text_input(&mgr.file_editor, theme.mono_sm)
        .key("gh-mgr-file-editor")
        .role("textbox")
        .label(i18n::tr("github_manager.files_content"))
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .h(290.0)
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(theme.canvas)
        .outline(1.0, 0.0, theme.rule)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .scroll(ScrollSpec::default())
        .on_edit(move |s: &mut S| &mut access(s).manager.file_editor);
    pane.child(editor).child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(beside_button(
                TextInput::new(&mgr.file_commit_msg)
                    .label(i18n::tr("github_manager.files_commit_message"))
                    .placeholder(i18n::tr("github_manager.files_commit_placeholder"))
                    .width(None)
                    .on_edit(move |s: &mut S| &mut access(s).manager.file_commit_msg)
                    .build(&kit)
                    .key("gh-mgr-file-commit-msg"),
            ))
            .child(
                Button::new(i18n::tr("github_manager.files_save"))
                    .variant(ButtonVariant::Submit)
                    .disabled(mgr.busy || !dirty)
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        let svc = Arc::clone(&gh.service);
                        gh.manager.save_remote_file(svc);
                    })
                    .build(&kit)
                    .key("gh-mgr-file-save"),
            ),
    )
}

fn loaded_file_header<S: 'static, F>(
    host: &GitHubHostState,
    loaded: &pica_github::FileContent,
    dirty: bool,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(
            text(loaded.path.clone())
                .font(theme.label_sm)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .children(dirty.then(|| {
            text(i18n::tr("github_manager.files_unsaved"))
                .font(theme.caption)
                .color(theme.warning)
                .shrink_by(0.0)
        }))
        .child(spacer());
    if mgr.local_target.is_some() {
        header = header.child(
            Button::new(i18n::tr("github_manager.files_download"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(mgr.busy)
                .on_press(move |s: &mut S| access(s).manager.request_download())
                .build(&kit)
                .key("gh-mgr-file-download"),
        );
    }
    let (Some(repo), Some(branch)) = (mgr.selected_repo(), &mgr.selected_branch) else {
        return header;
    };
    let pending = PendingConfirm::DeleteRepoFile {
        owner: repo.owner.clone(),
        name: repo.name.clone(),
        branch: branch.clone(),
        path: loaded.path.clone(),
        sha: loaded.sha.clone(),
    };
    header.child(
        Button::new(i18n::tr("github_manager.files_delete"))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .disabled(mgr.busy)
            .on_press(move |s: &mut S| access(s).manager.confirm = Some(pending.clone()))
            .build(&kit)
            .key("gh-mgr-file-delete"),
    )
}
