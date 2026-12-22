use std::sync::Arc;

use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip};

use super::super::DOCS_REPO_NAME;
use super::super::repo_link::docs_site_address;
use super::super::state::{GitHubHostAction, GitHubHostState};
use super::super::view::open_site_or_notice;
use super::PendingConfirm;
use super::ops::resolve_local_source_for_published_file;

// ---------------------------------------------------------------------------
// Tab 1: Unified Account-Wide Published Sites
// ---------------------------------------------------------------------------

pub(super) fn tab_sites_view<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let mut root = col().w_full().min_w(0.0).gap(10.0);

    // Header + account-wide Pages repository selector (defaults to `<login>/docs`, switchable to any repo).
    let mut header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .flex_wrap()
        .child(
            text(i18n::tr("github_manager.sites_header"))
                .font(theme.heading_sm)
                .color(theme.ink),
        )
        .child(spacer());

    if let Some(ctx) = &mgr.context
        && ctx.site_publishing_enabled
    {
        header = header
            .child(
                Button::new(i18n::tr("github_manager.sites_visibility"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        access(s)
                            .actions
                            .push(GitHubHostAction::ManageSiteVisibility);
                    })
                    .build(&kit)
                    .key("gh-mgr-sites-visibility"),
            )
            .child(
                Button::new(i18n::tr("github_manager.sites_republish"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        access(s)
                            .actions
                            .push(GitHubHostAction::OpenPublishDocsRequested);
                    })
                    .build(&kit)
                    .key("gh-mgr-sites-republish"),
            );
    }
    root = root.child(header);

    // Account-wide repo selector chips for inspecting Pages on `<login>/docs` OR any other repo.
    let mut repo_targets: Vec<(String, String)> = Vec::new();
    if let Some(user) = host.account.user() {
        repo_targets.push((user.login.clone(), DOCS_REPO_NAME.to_owned()));
    }
    for repo in &mgr.repos {
        let pair = (repo.owner.clone(), repo.name.clone());
        if !repo_targets.contains(&pair) {
            repo_targets.push(pair);
        }
    }
    if !repo_targets.is_empty() {
        let mut switcher = row().w_full().gap(6.0).flex_wrap().center_y().child(
            text(i18n::tr("github_manager.files_select_repo"))
                .font(theme.caption)
                .color(theme.muted),
        );
        for (idx, (owner, name)) in repo_targets.into_iter().take(8).enumerate() {
            let active = owner == mgr.sites_repo_owner && name == mgr.sites_repo_name;
            let label = format!("{owner}/{name}");
            let o = owner.clone();
            let n = name.clone();
            switcher = switcher.child(action_chip(
                format!("gh-mgr-sites-repo-{idx}"),
                label,
                if active { Tone::Accent } else { Tone::Subtle },
                active,
                mgr.busy,
                theme,
                move |s: &mut S| {
                    let gh = access(s);
                    let svc = Arc::clone(&gh.service);
                    gh.manager.select_sites_repo(o.clone(), n.clone(), svc);
                },
            ));
        }
        root = root.child(switcher);
    }

    // Pages status summary card.
    if let Some(summary) = &mgr.sites_pages {
        let pages_on = summary.pages.is_some();
        let badge_label = if pages_on {
            i18n::tr("github_manager.sites_pages_on")
        } else {
            i18n::tr("github_manager.sites_pages_off")
        };
        let mut status_row = row()
            .w_full()
            .center_y()
            .gap(8.0)
            .flex_wrap()
            .child(
                text(format!("{}/{}", summary.owner, summary.name))
                    .font(theme.ui_strong)
                    .color(theme.ink),
            )
            .child(
                Badge::new(badge_label)
                    .variant(if pages_on {
                        BadgeVariant::Accent
                    } else {
                        BadgeVariant::Subtle
                    })
                    .build(&kit),
            )
            .child(
                Badge::new(summary.branch.clone())
                    .variant(BadgeVariant::Subtle)
                    .build(&kit),
            );
        if let Some(pages) = &summary.pages {
            let url = pages.html_url.clone();
            status_row = status_row.child(
                Button::new(pages.html_url.clone())
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        open_site_or_notice(access(s), &url, tx);
                    })
                    .build(&kit)
                    .key("gh-mgr-pages-url"),
            );
        }
        status_row = status_row.child(spacer());
        let repo_html = summary.html_url.clone();
        status_row = status_row.child(
            Button::new(i18n::tr("github_manager.sites_open_source"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    open_site_or_notice(access(s), &repo_html, tx);
                })
                .build(&kit)
                .key("gh-mgr-sites-repo-github"),
        );
        if pages_on {
            let owner = summary.owner.clone();
            let name = summary.name.clone();
            status_row = status_row.child(
                Button::new(i18n::tr("github_manager.sites_disable_pages"))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| {
                        access(s).manager.confirm = Some(PendingConfirm::DisablePages {
                            owner: owner.clone(),
                            name: name.clone(),
                        });
                    })
                    .build(&kit)
                    .key("gh-mgr-disable-pages"),
            );
        } else {
            let owner = summary.owner.clone();
            let name = summary.name.clone();
            let branch = summary.branch.clone();
            let repo_slug = format!("{owner}/{name}");
            status_row = status_row.child(
                Button::new(i18n::tr_fmt!("github.docs_enable_pages", repository => &repo_slug))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        let svc = Arc::clone(&gh.service);
                        gh.manager.enable_sites_pages(
                            owner.clone(),
                            name.clone(),
                            branch.clone(),
                            svc,
                        );
                    })
                    .build(&kit)
                    .key("gh-mgr-enable-pages"),
            );
        }
        root = root.child(crate::ui_kit::sunken_card(theme).child(status_row));
    }

    // Two-pane body: Sites list (left) + Selected site files & actions (right).
    if mgr.sites.is_empty() {
        root = root.child(
            crate::ui_kit::sunken_card(theme).child(
                text(i18n::tr("github_manager.sites_empty"))
                    .font(theme.detail)
                    .color(theme.muted),
            ),
        );
        return root;
    }

    let mut left = col()
        .w(240.0)
        .shrink_by(0.0)
        .gap(6.0)
        .max_h(380.0)
        .scroll(ScrollSpec::default());
    for (idx, site) in mgr.sites.iter().enumerate() {
        let selected = mgr.selected_site == Some(idx);
        let site_name = site
            .title
            .clone()
            .or_else(|| site.folder.clone())
            .unwrap_or_else(|| i18n::tr("github_manager.sites_root_site"));
        let meta = match site.pages_count {
            Some(pages) => format!(
                "{} · {}",
                i18n::tr_fmt!("github_manager.sites_pages_count", count => pages),
                i18n::tr_fmt!("github_manager.sites_files_count", count => site.files.len())
            ),
            None => i18n::tr_fmt!("github_manager.sites_files_count", count => site.files.len()),
        };
        let row_card =
            crate::ui_kit::button_base(format!("gh-mgr-site-{idx}"), site_name.clone(), theme)
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(6.0)
                .fill(if selected { theme.raised } else { theme.sunken })
                .on_press(move |s: &mut S| {
                    access(s).manager.selected_site = Some(idx);
                    access(s).manager.confirm = None;
                })
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(site_name)
                                .font(theme.label_sm)
                                .color(theme.ink)
                                .clamp_in_box(1),
                        )
                        .child(
                            text(meta)
                                .font(theme.caption)
                                .color(theme.muted)
                                .clamp_in_box(1),
                        ),
                );
        left = left.child(row_card);
    }

    let mut right = crate::ui_kit::sunken_card(theme)
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0);
    if let Some(site_idx) = mgr.selected_site
        && let Some(site) = mgr.sites.get(site_idx)
    {
        let label = site
            .title
            .clone()
            .or_else(|| site.folder.clone())
            .unwrap_or_else(|| i18n::tr("github_manager.sites_root_site"));
        let mut site_actions = row()
            .w_full()
            .center_y()
            .gap(6.0)
            .flex_wrap()
            .child(text(label.clone()).font(theme.heading_sm).color(theme.ink))
            .child(spacer());

        if let Some(summary) = &mgr.sites_pages {
            if let Some(pages) = &summary.pages {
                let url = match &site.folder {
                    Some(folder) => docs_site_address(&pages.html_url, folder),
                    None => pages.html_url.clone(),
                };
                site_actions = site_actions.child(
                    Button::new(i18n::tr("github_manager.sites_open_url"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            open_site_or_notice(access(s), &url, tx);
                        })
                        .build(&kit)
                        .key("gh-mgr-site-open-url"),
                );
            }
            let repo_url = summary.clone_url.clone();
            let branch = summary.branch.clone();
            let subdir = site.folder.clone();
            site_actions = site_actions.child(
                Button::new(i18n::tr("github_manager.sites_delete_site"))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| {
                        access(s).manager.confirm = Some(PendingConfirm::DeleteSite {
                            repo_url: repo_url.clone(),
                            branch: branch.clone(),
                            subdir: subdir.clone(),
                            label: label.clone(),
                        });
                    })
                    .build(&kit)
                    .key("gh-mgr-site-delete"),
            );
        }
        right = right.child(site_actions);

        let mut files_list = col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .max_h(320.0)
            .scroll(ScrollSpec::default());
        for (fidx, rel_path) in site.files.iter().enumerate() {
            let has_local = mgr
                .local_target
                .as_deref()
                .and_then(|root| resolve_local_source_for_published_file(root, rel_path))
                .is_some();
            let mut file_row = row()
                .w_full()
                .min_w(0.0)
                .center_y()
                .gap(6.0)
                .px(8.0)
                .py(5.0)
                .radius(5.0)
                .fill(theme.paper)
                .child(
                    text(rel_path.clone())
                        .font(theme.mono_sm)
                        .color(theme.ink)
                        .clamp_in_box(1)
                        .grow(1.0),
                );
            if has_local {
                let rel_for_open = rel_path.clone();
                file_row = file_row.child(
                    Button::new(i18n::tr("github_manager.sites_open_source"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S| {
                            access(s)
                                .manager
                                .open_local_source_for_published_file(&rel_for_open);
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-site-open-src-{fidx}")),
                );
            }
            if let Some(summary) = &mgr.sites_pages {
                let repo_url = summary.clone_url.clone();
                let branch = summary.branch.clone();
                let subdir = site.folder.clone();
                let file_path = rel_path.clone();
                file_row = file_row.child(
                    Button::new(i18n::tr("github_manager.sites_delete_file"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(mgr.busy)
                        .on_press(move |s: &mut S| {
                            access(s).manager.confirm = Some(PendingConfirm::DeleteSiteFile {
                                repo_url: repo_url.clone(),
                                branch: branch.clone(),
                                subdir: subdir.clone(),
                                path: file_path.clone(),
                            });
                        })
                        .build(&kit)
                        .key(format!("gh-mgr-site-del-file-{fidx}")),
                );
            }
            files_list = files_list.child(file_row);
        }
        right = right.child(files_list);
    }

    root.child(row().w_full().min_w(0.0).gap(10.0).child(left).child(right))
}
