//! Top row of the Sync tab: a local folder and the repository it is backed up to.

use std::path::PathBuf;
use std::sync::Arc;

use pica_git::OverwriteDirection;
use rune::{El, Tx, row, spacer, text};
use rune_kit::{ComboboxOption, ControlSize, IconButton, IconButtonVariant, glyphs};

use crate::i18n;
use crate::theme::WorkbenchTheme;

use super::super::repo_link::folder_name;
use super::super::state::GitHubHostState;
use super::super::view::open_site_or_notice;
use super::SyncPanel;
use super::widgets::{MenuAction, Picker, more_menu, picker_view};

/// Which folder is backed up to which repository, and the rarer actions.
pub(super) fn toolbar<S: 'static, F>(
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

    let mut folders: Vec<PathBuf> = mgr
        .context
        .as_ref()
        .map(|c| c.known_workspaces.clone())
        .unwrap_or_default();
    if let Some(target) = &mgr.local_target
        && !folders.contains(target)
    {
        folders.insert(0, target.clone());
    }
    let folder_options: Vec<ComboboxOption> = folders
        .iter()
        .map(|path| {
            // Same-named folders are told apart by where they are backed up,
            // or by their location while that is unknown.
            let detail = match mgr.folder_repos.get(path) {
                Some(Some(repo)) => format!("→ {repo}"),
                Some(None) => i18n::tr("github_manager.sync_folder_unlinked"),
                None => path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            };
            ComboboxOption::new(path.to_string_lossy(), folder_name(path)).detail(detail)
        })
        .collect();
    let current_folder = mgr
        .local_target
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let folder_picker = picker_view(
        Picker {
            key: "gh-mgr-folder",
            label: i18n::tr("github_manager.sync_folder"),
            placeholder: i18n::tr("github_manager.sync_choose_folder"),
            width: 220.0,
            state: &mgr.folder_picker,
            options: &folder_options,
            current: current_folder.as_deref(),
            disabled: mgr.busy,
        },
        &kit,
        popups,
        access,
        |m| &mut m.folder_picker,
        |h, id| h.manager.select_local_target(PathBuf::from(id)),
    );
    let browse = IconButton::new(&glyphs::FOLDER_OPEN)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(i18n::tr("menu.open_folder"))
        .help(i18n::tr("menu.open_folder"))
        .on_press(move |_: &mut S, tx: &mut Tx| {
            let options = rune::FileDialogOptions {
                title: i18n::tr("github_manager.sync_choose_folder"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(options, move |s: &mut S, res, _tx| {
                if let Ok(Some(folder)) = res {
                    access(s).manager.select_local_target(folder);
                }
            });
        })
        .build(&kit)
        .key("gh-mgr-folder-browse");

    let mut bar = row()
        .key("gh-mgr-sync-toolbar")
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(folder_picker)
        .child(browse);

    let Some(status) = mgr.git_status.as_ref() else {
        return bar;
    };
    bar = bar.child(match status.remote_url.as_deref() {
        Some(remote) => destination(remote, theme, access),
        None => spacer(),
    });
    // One branch is nothing to choose from; the menu can still add another.
    let branch_options: Vec<ComboboxOption> = mgr
        .git_branches
        .iter()
        .filter(|b| !b.is_remote)
        .map(|b| ComboboxOption::new(b.name.clone(), b.name.clone()))
        .collect();
    if branch_options.len() > 1 || status.branch.is_none() {
        bar = bar.child(picker_view(
            Picker {
                key: "gh-mgr-branch",
                label: i18n::tr("github_manager.sync_branch"),
                placeholder: i18n::tr("github_manager.sync_no_branch"),
                width: 150.0,
                state: &mgr.branch_picker,
                options: &branch_options,
                current: status.branch.as_deref(),
                disabled: mgr.busy || status.is_merging,
            },
            &kit,
            popups,
            access,
            |m| &mut m.branch_picker,
            |h, id| {
                let current = h
                    .manager
                    .git_status
                    .as_ref()
                    .and_then(|s| s.branch.as_deref());
                if current != Some(id) {
                    h.manager.checkout_local_branch(id.to_owned());
                }
            },
        ));
    }

    if mgr.busy {
        return bar;
    }
    let mut remote_group = Vec::new();
    let mut overwrite_group = Vec::new();
    if status.remote_name.is_some() && status.branch.is_some() && !status.is_merging {
        remote_group.push(MenuAction::new(
            "gh-mgr-menu-pull",
            i18n::tr("github_manager.sync_pull"),
            |h, _| {
                let svc = Arc::clone(&h.service);
                h.manager.pull_local(svc);
            },
        ));
        overwrite_group.push(
            MenuAction::new(
                "gh-mgr-menu-remote-to-local",
                i18n::tr("github_manager.sync_remote_to_local"),
                |h, _| {
                    let svc = Arc::clone(&h.service);
                    h.manager
                        .preview_overwrite(OverwriteDirection::RemoteToLocal, svc);
                },
            )
            .danger(),
        );
        overwrite_group.push(
            MenuAction::new(
                "gh-mgr-menu-local-to-remote",
                i18n::tr("github_manager.sync_local_to_remote"),
                |h, _| {
                    let svc = Arc::clone(&h.service);
                    h.manager
                        .preview_overwrite(OverwriteDirection::LocalToRemote, svc);
                },
            )
            .danger(),
        );
    }
    let mut manage_group = Vec::new();
    if !status.is_merging {
        manage_group.push(MenuAction::new(
            "gh-mgr-menu-branches",
            i18n::tr("github_manager.git_branches"),
            |h, _| h.manager.show_sync_panel(SyncPanel::Branches),
        ));
    }
    manage_group.push(MenuAction::new(
        "gh-mgr-menu-history",
        i18n::tr("github_manager.git_history"),
        |h, _| h.manager.show_sync_panel(SyncPanel::History),
    ));
    bar.child(more_menu(
        "gh-mgr-sync-more".to_owned(),
        mgr,
        vec![remote_group, manage_group, overwrite_group],
        &kit,
        popups,
        access,
    ))
}

/// "→ owner/name", opening the repository when it is on GitHub.
fn destination<S: 'static, F>(remote: &str, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let name = repo_label(remote);
    let label = i18n::tr_fmt!("github_manager.sync_destination", repo => &name);
    let name_text = text(label.clone())
        .font(theme.detail)
        .color(theme.ink)
        .truncate()
        .shrink()
        .min_w(0.0);
    let shown = if is_github(remote) {
        let url = format!("https://github.com/{name}");
        crate::ui_kit::button_base("gh-mgr-sync-destination", label, theme)
            .px(6.0)
            .py(4.0)
            .radius(5.0)
            .on_press(move |s: &mut S, tx: &mut Tx| open_site_or_notice(access(s), &url, tx))
            .child(name_text)
    } else {
        row().key("gh-mgr-sync-destination").child(name_text)
    };
    // Takes the free space of the row, so a long name is cut off instead of
    // pushing the controls after it out of the dialog.
    row()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .center_y()
        .gap(4.0)
        .child(text("→").font(theme.label_sm).color(theme.muted))
        .child(shown.shrink().min_w(0.0))
}

/// Splits a remote address into host and path, without user or password.
fn split_remote(remote: &str) -> Option<(&str, &str)> {
    let (authority, path) = match remote.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => remote.split_once(':')?,
    };
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    // One letter is a Windows drive, not a host.
    (host.len() > 1 && !path.is_empty()).then_some((host, path))
}

fn is_github(remote: &str) -> bool {
    split_remote(remote).is_some_and(|(host, path)| {
        host.eq_ignore_ascii_case("github.com") && path.split('/').count() == 2
    })
}

/// "owner/name" on GitHub, "host/path" elsewhere, a local path as it is.
pub(super) fn repo_label(remote: &str) -> String {
    match split_remote(remote) {
        Some((_, path)) if is_github(remote) => path.to_owned(),
        Some((host, path)) => format!("{host}/{path}"),
        None => remote.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_read_as_repository_names_without_secrets() {
        for (remote, label, github) in [
            ("https://github.com/octo-cat/nav.git", "octo-cat/nav", true),
            (
                "https://x:secret@github.com/octo-cat/nav",
                "octo-cat/nav",
                true,
            ),
            ("git@github.com:octo-cat/nav.git", "octo-cat/nav", true),
            (
                "ssh://git@github.com:22/octo-cat/nav.git",
                "octo-cat/nav",
                true,
            ),
            (
                "https://example.com/a/笔记 😀.git",
                "example.com/a/笔记 😀",
                false,
            ),
            (
                "https://github.com.example.com/a/b",
                "github.com.example.com/a/b",
                false,
            ),
            ("/tmp/远端.git", "/tmp/远端.git", false),
            ("C:\\notes\\远端.git", "C:\\notes\\远端.git", false),
        ] {
            assert_eq!(repo_label(remote), label);
            assert_eq!(is_github(remote), github, "{remote}");
        }
    }
}
