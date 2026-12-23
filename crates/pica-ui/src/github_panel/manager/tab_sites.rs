use std::sync::Arc;

use pica_git::RemotePublishedSite;
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ComboboxOption, ControlSize, SegmentedControl};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::WorkbenchTheme;

use super::super::DOCS_REPO_NAME;
use super::super::repo_link::docs_site_address;
use super::super::state::{GitHubHostAction, GitHubHostState};
use super::super::view::open_site_or_notice;
use super::look_view::look_view;
use super::ops::resolve_local_source_for_published_file;
use super::widgets::{MenuAction, Picker, more_menu, picker_view};
use super::{PagesRepoSummary, PendingConfirm, SitePanel};

/// The Published Sites tab: repository on top, sites on the left, the files of
/// one site on the right.
pub(super) fn tab_sites_view<S: 'static, F>(
    host: &GitHubHostState,
    theme: WorkbenchTheme,
    popups: &mut Vec<El>,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let mut root = col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(toolbar(host, theme, popups, access));
    root = root.children(
        mgr.sites_pages
            .as_ref()
            .map(|summary| pages_status(host, summary, theme, access)),
    );
    if mgr.sites.is_empty() {
        let message = if mgr.sites_loading {
            i18n::tr("github_manager.loading")
        } else {
            i18n::tr("github_manager.sites_empty")
        };
        return root.child(crate::ui_kit::empty_state(
            "gh-mgr-sites-empty",
            message,
            None,
            theme,
        ));
    }

    let mut list = col()
        .w(210.0)
        .shrink_by(0.0)
        .gap(2.0)
        .max_h(360.0)
        .scroll(ScrollSpec::default());
    if mgr.has_home_entry() {
        list = list.child(entry_row(
            "gh-mgr-site-home".to_owned(),
            i18n::tr("github_manager.look_home"),
            i18n::tr_fmt!("github_manager.look_home_meta", count => mgr.sites.len()),
            mgr.look.home,
            None,
            theme,
            access,
        ));
    }
    for (idx, site) in mgr.sites.iter().enumerate() {
        list = list.child(site_row(
            idx,
            site,
            !mgr.look.home && mgr.selected_site == Some(idx),
            theme,
            access,
        ));
    }
    let detail = if mgr.look.home {
        Some(home_detail(host, theme, access))
    } else {
        mgr.selected_site
            .and_then(|idx| mgr.sites.get(idx))
            .map(|site| site_detail(host, site, theme, access))
    };
    root.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(12.0)
            .child(rune_kit::ScrollBar::scroll_bar(list, &theme.kit()))
            .children(detail),
    )
}

fn site_label(site: &RemotePublishedSite) -> String {
    site.title
        .clone()
        .or_else(|| site.folder.clone())
        .unwrap_or_else(|| i18n::tr("github_manager.sites_root_site"))
}

fn toolbar<S: 'static, F>(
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

    // `<login>/docs` comes first: it is where Pica publishes by default.
    let mut slugs: Vec<String> = host
        .account
        .user()
        .map(|user| format!("{}/{DOCS_REPO_NAME}", user.login))
        .into_iter()
        .collect();
    for repo in &mgr.repos {
        let slug = format!("{}/{}", repo.owner, repo.name);
        if !slugs.contains(&slug) {
            slugs.push(slug);
        }
    }
    let options: Vec<ComboboxOption> = slugs
        .into_iter()
        .map(|slug| ComboboxOption::new(slug.clone(), slug))
        .collect();
    let current = format!("{}/{}", mgr.sites_repo_owner, mgr.sites_repo_name);
    let mut bar = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(picker_view(
            Picker {
                key: "gh-mgr-sites-repo",
                label: i18n::tr("github_manager.files_select_repo"),
                placeholder: i18n::tr("github_manager.files_select_repo"),
                width: 300.0,
                state: &mgr.sites_picker,
                options: &options,
                current: Some(&current),
                disabled: mgr.busy,
            },
            &kit,
            popups,
            access,
            |m| &mut m.sites_picker,
            |h, id| {
                if let Some((owner, name)) = id.split_once('/') {
                    let svc = Arc::clone(&h.service);
                    h.manager
                        .select_sites_repo(owner.to_owned(), name.to_owned(), svc);
                }
            },
        ))
        .child(spacer());

    let publishing = mgr
        .context
        .as_ref()
        .is_some_and(|ctx| ctx.site_publishing_enabled);
    if publishing {
        bar = bar.child(
            Button::new(i18n::tr("github_manager.sites_publish"))
                .variant(ButtonVariant::Submit)
                .on_press(move |s: &mut S| {
                    access(s)
                        .actions
                        .push(GitHubHostAction::OpenPublishDocsRequested);
                })
                .build(&kit)
                .key("gh-mgr-sites-republish"),
        );
    }

    let mut common = Vec::new();
    if publishing {
        common.push(MenuAction::new(
            "gh-mgr-menu-visibility",
            i18n::tr("github_manager.sites_visibility"),
            |h, _| h.actions.push(GitHubHostAction::ManageSiteVisibility),
        ));
    }
    let mut danger = Vec::new();
    if let Some(summary) = &mgr.sites_pages {
        let html_url = summary.html_url.clone();
        common.push(MenuAction::new(
            "gh-mgr-menu-repo-github",
            i18n::tr("github_manager.sites_open_source"),
            move |h, tx| {
                open_site_or_notice(h, &html_url, tx);
            },
        ));
        if summary.pages.is_some() && !mgr.busy {
            let pending = PendingConfirm::DisablePages {
                owner: summary.owner.clone(),
                name: summary.name.clone(),
            };
            danger.push(
                MenuAction::new(
                    "gh-mgr-menu-disable-pages",
                    i18n::tr("github_manager.sites_disable_pages"),
                    move |h, _| h.manager.confirm = Some(pending.clone()),
                )
                .danger(),
            );
        }
    }
    if common.is_empty() && danger.is_empty() {
        return bar;
    }
    bar.child(more_menu(
        "gh-mgr-sites-more".to_owned(),
        mgr,
        vec![common, danger],
        &kit,
        popups,
        access,
    ))
}

/// The public address, or an offer to turn GitHub Pages on.
fn pages_status<S: 'static, F>(
    host: &GitHubHostState,
    summary: &PagesRepoSummary,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let line = row().w_full().min_w(0.0).center_y().gap(8.0);
    if let Some(pages) = &summary.pages {
        let url = pages.html_url.clone();
        return line
            .child(
                text(i18n::tr("github_manager.sites_pages_on"))
                    .font(theme.detail)
                    .color(theme.muted),
            )
            .child(
                Button::new(url.clone())
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        open_site_or_notice(access(s), &url, tx);
                    })
                    .build(&kit)
                    .key("gh-mgr-pages-url"),
            );
    }
    let owner = summary.owner.clone();
    let name = summary.name.clone();
    let branch = summary.branch.clone();
    line.child(
        text(i18n::tr("github_manager.sites_pages_off"))
            .font(theme.detail)
            .color(theme.muted)
            .wrap_in_row(),
    )
    .child(
        Button::new(i18n::tr("github_manager.sites_enable_pages"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .disabled(host.manager.busy)
            .on_press(move |s: &mut S| {
                let gh = access(s);
                let svc = Arc::clone(&gh.service);
                gh.manager
                    .enable_sites_pages(owner.clone(), name.clone(), branch.clone(), svc);
            })
            .build(&kit)
            .key("gh-mgr-enable-pages"),
    )
}

fn site_row<S: 'static, F>(
    idx: usize,
    site: &RemotePublishedSite,
    selected: bool,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let label = site_label(site);
    let meta = match site.pages_count {
        Some(pages) => i18n::tr_fmt!("github_manager.sites_pages_count", count => pages),
        None => i18n::tr_fmt!("github_manager.sites_files_count", count => site.files.len()),
    };
    entry_row(
        format!("gh-mgr-site-{idx}"),
        label,
        meta,
        selected,
        Some(idx),
        theme,
        access,
    )
}

/// One line of the list: the docs home (`site` is `None`) or a site.
fn entry_row<S: 'static, F>(
    key: String,
    label: String,
    meta: String,
    selected: bool,
    site: Option<usize>,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    crate::ui_kit::button_base(key, label.clone(), theme)
        .w_full()
        .px(10.0)
        .py(7.0)
        .radius(6.0)
        .fill(if selected {
            theme.selection
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut S| {
            access(s).manager.show_site(site);
        })
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(label)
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
        )
}

fn home_detail<S: 'static, F>(host: &GitHubHostState, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let url = mgr
        .sites_pages
        .as_ref()
        .and_then(|summary| summary.pages.as_ref())
        .map(|pages| pages.html_url.clone());
    let header = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(
            text(i18n::tr("github_manager.look_home"))
                .font(theme.heading_sm)
                .color(theme.ink),
        )
        .child(spacer())
        .children(url.map(|url| open_button(url, theme, access)));
    let default_title = i18n::tr_fmt!("github.docs_index_title", login => &mgr.sites_repo_owner);
    detail_column()
        .child(header)
        .child(look_view(host, default_title, theme, access))
}

fn detail_column() -> El {
    col().grow(1.0).w(0.0).min_w(0.0).gap(8.0)
}

fn open_button<S: 'static, F>(url: String, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    Button::new(i18n::tr("github_manager.sites_open_url"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            open_site_or_notice(access(s), &url, tx);
        })
        .build(&theme.kit())
        .key("gh-mgr-site-open-url")
}

fn site_detail<S: 'static, F>(
    host: &GitHubHostState,
    site: &RemotePublishedSite,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let label = site_label(site);
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(
            text(label.clone())
                .font(theme.heading_sm)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(spacer());
    if let Some(summary) = &mgr.sites_pages {
        if let Some(pages) = &summary.pages {
            let url = match &site.folder {
                Some(folder) => docs_site_address(&pages.html_url, folder),
                None => pages.html_url.clone(),
            };
            header = header.child(open_button(url, theme, access));
        }
        let pending = PendingConfirm::DeleteSite {
            repo_url: summary.clone_url.clone(),
            branch: summary.branch.clone(),
            subdir: site.folder.clone(),
            label,
        };
        header = header.child(
            Button::new(i18n::tr("github_manager.sites_delete_site"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(mgr.busy)
                .on_press(move |s: &mut S| access(s).manager.confirm = Some(pending.clone()))
                .build(&kit)
                .key("gh-mgr-site-delete"),
        );
    }

    let panels = [
        i18n::tr("github_manager.look_panel"),
        i18n::tr_fmt!("github_manager.sites_files_count", count => site.files.len()),
    ];
    let panel = mgr.look.panel;
    let detail = detail_column().child(header).child(
        row().child(
            SegmentedControl::new(&panels, Some(usize::from(panel == SitePanel::Files)))
                .label(i18n::tr("github_manager.look_panel"))
                .width(Some(200.0))
                .on_pick(move |s: &mut S, idx: usize, _: &mut Tx| {
                    access(s).manager.look.panel = if idx == 1 {
                        SitePanel::Files
                    } else {
                        SitePanel::Look
                    };
                })
                .build(&kit)
                .key("gh-mgr-site-panels"),
        ),
    );
    if panel == SitePanel::Look {
        let default_title = site
            .folder
            .clone()
            .unwrap_or_else(|| i18n::tr("github_manager.sites_root_site"));
        return detail.child(look_view(host, default_title, theme, access));
    }

    let source_root = mgr
        .local_target
        .as_deref()
        .filter(|_| mgr.target_is_active_workspace());
    let mut files = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .max_h(320.0)
        .scroll(ScrollSpec::default());
    for (idx, path) in site.files.iter().enumerate() {
        let mut line = row().w_full().min_w(0.0).center_y().gap(6.0).py(2.0).child(
            text(path.clone())
                .font(theme.detail)
                .color(theme.ink)
                .clamp_in_box(1)
                .grow(1.0),
        );
        let has_source = source_root
            .is_some_and(|root| resolve_local_source_for_published_file(root, path).is_some());
        if has_source {
            let published = path.clone();
            line = line.child(
                Button::new(i18n::tr("github_manager.edit_in_pica"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        access(s)
                            .manager
                            .open_local_source_for_published_file(&published);
                    })
                    .build(&kit)
                    .key(format!("gh-mgr-site-open-src-{idx}")),
            );
        }
        if let Some(summary) = &mgr.sites_pages {
            let pending = PendingConfirm::DeleteSiteFile {
                repo_url: summary.clone_url.clone(),
                branch: summary.branch.clone(),
                subdir: site.folder.clone(),
                path: path.clone(),
            };
            line = line.child(
                Button::new(i18n::tr("github_manager.sites_delete_file"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .disabled(mgr.busy)
                    .on_press(move |s: &mut S| access(s).manager.confirm = Some(pending.clone()))
                    .build(&kit)
                    .key(format!("gh-mgr-site-del-file-{idx}")),
            );
        }
        files = files.child(line);
    }
    detail.child(rune_kit::ScrollBar::scroll_bar(files, &kit))
}
