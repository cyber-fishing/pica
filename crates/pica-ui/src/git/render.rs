//! Painting the Git panel.

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement, Render,
    Styled, Window, div, px, uniform_list,
};
use pica_git::{DiffLine, PushPlan, RepoStatus, Resolution};

use super::panel::{GitPanel, Load, Notice};
use super::view_model::{self, FileRow, Section};
use crate::components::{
    Button, CountBadge, EmptyState, Icon, ListRow, SectionHeader, icon_button,
};
use crate::github;
use crate::i18n;
use crate::theme::Theme;

/// One line of the file list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Header(Section, usize),
    Row(usize),
}

/// Section headers followed by their rows; empty sections are omitted.
fn items(rows: &[FileRow]) -> Vec<Item> {
    let mut items = Vec::new();
    for section in [Section::Conflicts, Section::Staged, Section::Changes] {
        let members: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.section == section)
            .map(|(index, _)| index)
            .collect();
        if !members.is_empty() {
            items.push(Item::Header(section, members.len()));
            items.extend(members.into_iter().map(Item::Row));
        }
    }
    items
}

fn section_title(section: Section) -> gpui::SharedString {
    i18n::tr(match section {
        Section::Conflicts => "git.section_conflicts",
        Section::Staged => "git.section_staged",
        Section::Changes => "git.section_changes",
    })
}

impl GitPanel {
    fn centered(state: EmptyState) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(state)
            .into_any_element()
    }

    fn header(&self, cx: &mut Context<Self>) -> SectionHeader {
        SectionHeader::new(i18n::tr("git.panel")).action(
            icon_button("git-refresh", Icon::Refresh, i18n::tr("git.refresh"))
                .disabled(self.is_running())
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
        )
    }

    fn branch_block(&self, status: &RepoStatus, theme: &Theme) -> impl IntoElement {
        let shell = theme.shell;
        let mut block = div()
            .flex()
            .flex_col()
            .px(px(shell.panel_padding))
            .py(px(shell.gap))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(view_model::branch_title(&status.branch)),
            )
            .child(
                div()
                    .text_color(theme.text_muted)
                    .child(view_model::upstream_line(&status.branch)),
            );
        let progress = status.in_progress.map(|operation| {
            i18n::tr(match operation {
                pica_git::InProgress::Merge => "git.in_progress_merge",
                pica_git::InProgress::Rebase => "git.in_progress_rebase",
                pica_git::InProgress::CherryPick => "git.in_progress_cherry_pick",
                pica_git::InProgress::Revert => "git.in_progress_revert",
            })
        });
        if let Some(text) = progress {
            block = block.child(
                div()
                    .text_color(shell.warning)
                    .whitespace_normal()
                    .child(text),
            );
        }
        if status.outside_changes > 0 {
            block = block.child(
                div()
                    .text_color(theme.text_muted)
                    .whitespace_normal()
                    .child(i18n::text(
                        "git.outside",
                        &[("count".to_owned(), status.outside_changes.to_string())],
                        "",
                    )),
            );
        }
        block
    }

    fn notice_line(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.is_running() {
            return None;
        }
        let Notice {
            text,
            error,
            offers_sign_in,
        } = self.notice.clone()?;
        let color = if error {
            theme.shell.danger
        } else {
            theme.text_muted
        };
        let line = div()
            .px(px(theme.shell.panel_padding))
            .py(px(theme.shell.gap))
            .text_color(color)
            .whitespace_normal()
            .child(text);
        let line = if offers_sign_in && github::PLUGIN.enabled(cx) {
            line.child(
                div()
                    .debug_selector(|| "git-sign-in-offer".to_owned())
                    .child(sign_in_button(cx)),
            )
        } else {
            line
        };
        Some(line.into_any_element())
    }

    /// The offer to create a GitHub repository for a workspace whose repository
    /// has no remote, while an account is signed in.
    fn repository_offer(
        &self,
        status: &RepoStatus,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        (status.remotes.is_empty() && github::PLUGIN.enabled(cx) && github::is_signed_in(cx)).then(
            || {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme.shell.gap))
                    .px(px(theme.shell.panel_padding))
                    .py(px(theme.shell.gap))
                    .child(
                        div()
                            .text_color(theme.text_muted)
                            .whitespace_normal()
                            .child(i18n::tr("git.no_remote_offer")),
                    )
                    .child(create_repository_button(cx))
                    .into_any_element()
            },
        )
    }

    fn running_line(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.is_running().then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(theme.shell.panel_padding))
                .py(px(theme.shell.gap))
                .text_color(theme.text_muted)
                .child(i18n::tr("git.running"))
                .child(
                    Button::new("git-cancel-running")
                        .label(i18n::tr("git.cancel"))
                        .small()
                        .on_click(cx.listener(|this, _, _, _| this.cancel_running())),
                )
                .into_any_element()
        })
    }

    fn commit_block(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = theme.shell;
        let busy = self.is_running();
        div()
            .flex()
            .flex_col()
            .gap(px(shell.gap))
            .px(px(shell.panel_padding))
            .pb(px(shell.gap))
            .child(self.message.clone())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(shell.gap))
                    .child(
                        Button::new("git-commit")
                            .label(i18n::tr("git.commit"))
                            .primary()
                            .small()
                            .flex_fill()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.request_commit(cx))),
                    )
                    .child(
                        Button::new("git-pull")
                            .label(i18n::tr("git.pull"))
                            .small()
                            .flex_fill()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.request_pull(cx))),
                    )
                    .child(
                        Button::new("git-push")
                            .label(i18n::tr("git.push"))
                            .small()
                            .flex_fill()
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.request_push(window, cx)),
                            ),
                    ),
            )
    }

    fn push_confirmation(
        &self,
        plan: &PushPlan,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let shell = theme.shell;
        let args = [
            ("local".to_owned(), plan.local_branch.clone()),
            ("remote".to_owned(), plan.remote.clone()),
            ("branch".to_owned(), plan.remote_branch.clone()),
            ("url".to_owned(), plan.url.clone()),
        ];
        let question = match plan.ahead {
            Some(count) => {
                let mut args = args.to_vec();
                args.push(("count".to_owned(), count.to_string()));
                i18n::text("git.confirm_push_commits", &args, "")
            }
            None => i18n::text("git.confirm_push", &args, ""),
        };
        let upstream = plan.sets_upstream.then(|| {
            i18n::text(
                "git.confirm_upstream",
                &[("local".to_owned(), plan.local_branch.clone())],
                "",
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(shell.gap))
            .m(px(shell.panel_padding))
            .p(px(shell.panel_padding))
            .rounded(px(shell.radius_md))
            .border_1()
            .border_color(shell.warning)
            .child(div().whitespace_normal().child(question))
            .children(upstream.map(|note| {
                div()
                    .text_color(theme.text_muted)
                    .whitespace_normal()
                    .child(note)
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(shell.gap))
                    .child(
                        Button::new("git-push-confirm")
                            .label(i18n::tr("git.confirm_push_button"))
                            .primary()
                            .small()
                            .flex_fill()
                            .disabled(self.is_running())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_push(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("git-push-cancel")
                            .label(i18n::tr("git.cancel"))
                            .small()
                            .flex_fill()
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_push(cx))),
                    ),
            )
    }

    fn section_header(
        &self,
        section: Section,
        count: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = theme.shell;
        let batch = match section {
            Section::Conflicts => None,
            Section::Staged => Some(("git-unstage-all", Icon::Minus, "git.unstage_all")),
            Section::Changes => Some(("git-stage-all", Icon::Plus, "git.stage_all")),
        };
        div()
            .h(px(shell.row_height))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(shell.panel_padding))
            .text_color(theme.text_muted)
            .text_size(px(shell.ui_font_size_small))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(shell.gap))
                    .child(section_title(section))
                    .child(CountBadge::new(count)),
            )
            .children(batch.map(|(id, icon, tooltip)| {
                icon_button(id, icon, i18n::tr(tooltip))
                    .disabled(self.is_running())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let paths = this.section_paths(section);
                        if section == Section::Staged {
                            this.unstage(paths, window, cx);
                        } else {
                            this.stage(paths, window, cx);
                        }
                    }))
            }))
            .into_any_element()
    }

    fn file_row(
        &self,
        index: usize,
        row: &FileRow,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = theme.shell;
        let badge_color = match row.badge {
            "A" | "U" | "C" => shell.success,
            "D" | "!" => shell.danger,
            "R" | "T" => shell.info,
            _ => shell.warning,
        };
        let label = row.label();
        let tooltip = match &row.original {
            Some(original) => format!("{} → {label}", original.to_string_lossy()),
            None => label.clone(),
        };
        let active = self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.path == row.path && selected.section == row.section);
        let busy = self.is_running();
        let open_row = row.clone();
        let toggle_path = row.path.clone();
        let section = row.section;
        let mut actions = div().flex().flex_row().items_center();
        if !row.deleted {
            actions = actions.child(
                icon_button(
                    ("git-open", index),
                    Icon::FileText,
                    i18n::tr("git.open_file"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open(&open_row, cx);
                })),
            );
        }
        if section != Section::Conflicts {
            let (icon, key) = if section == Section::Staged {
                (Icon::Minus, "git.unstage")
            } else {
                (Icon::Plus, "git.stage")
            };
            actions = actions.child(
                icon_button(("git-toggle", index), icon, i18n::tr(key))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if section == Section::Staged {
                            this.unstage(vec![toggle_path.clone()], window, cx);
                        } else {
                            this.stage(vec![toggle_path.clone()], window, cx);
                        }
                    })),
            );
        }
        ListRow::new(("git-row", index), label)
            .leading(
                div()
                    .w(px(shell.inline_icon_size))
                    .text_color(badge_color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.badge),
            )
            .active(active)
            .tooltip(tooltip)
            .detail(actions)
            .on_click(cx.listener(move |this, _, _, cx| this.select_index(index, cx)))
            .into_any_element()
    }

    fn file_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = items(&self.rows).len();
        if count == 0 {
            return div()
                .flex_1()
                .min_h_0()
                .child(EmptyState::new(Icon::Check, i18n::tr("git.clean")))
                .into_any_element();
        }
        uniform_list(
            "git-files",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let theme = Theme::current(cx);
                let items = items(&this.rows);
                range
                    .filter_map(|position| items.get(position).copied())
                    .map(|item| match item {
                        Item::Header(section, count) => {
                            this.section_header(section, count, &theme, cx)
                        }
                        Item::Row(index) => this
                            .rows
                            .get(index)
                            .cloned()
                            .map(|row| this.file_row(index, &row, &theme, cx))
                            .unwrap_or_else(|| div().into_any_element()),
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .into_any_element()
    }

    fn conflict_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let row = self.selected.as_ref()?;
        let kind = row.conflict?;
        let shell = theme.shell;
        let busy = self.is_running();
        let ask = |id: &'static str, key: &str, resolution: Resolution, cx: &mut Context<Self>| {
            let path = row.path.clone();
            Button::new(id)
                .label(i18n::tr(key))
                .small()
                .flex_fill()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_resolve(path.clone(), resolution, cx);
                }))
        };
        let stage_path = row.path.clone();
        let mut buttons = div().flex().flex_row().gap(px(shell.gap));
        if self.can_pick_side() {
            buttons = buttons
                .child(ask(
                    "git-keep-local",
                    "git.keep_local",
                    Resolution::KeepLocal,
                    cx,
                ))
                .child(ask(
                    "git-take-remote",
                    "git.take_remote",
                    Resolution::TakeRemote,
                    cx,
                ));
        }
        let buttons = buttons.child(
            Button::new("git-mark-resolved")
                .label(i18n::tr("git.mark_resolved"))
                .small()
                .flex_fill()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.stage(vec![stage_path.clone()], window, cx);
                })),
        );
        let confirmation = self
            .pending_resolve
            .as_ref()
            .filter(|(path, _)| *path == row.path)
            .map(|(path, resolution)| {
                let key = match resolution {
                    Resolution::KeepLocal => "git.confirm_keep_local",
                    Resolution::TakeRemote => "git.confirm_take_remote",
                };
                let question =
                    i18n::text(key, &[("path".to_owned(), path.display().to_string())], key);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.gap))
                    .p(px(shell.panel_padding))
                    .rounded(px(shell.radius_md))
                    .border_1()
                    .border_color(shell.warning)
                    .child(div().whitespace_normal().child(question))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(shell.gap))
                            .child(
                                Button::new("git-resolve-confirm")
                                    .label(i18n::tr("git.confirm_resolve_button"))
                                    .primary()
                                    .small()
                                    .flex_fill()
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_resolve(cx);
                                    })),
                            )
                            .child(
                                Button::new("git-resolve-cancel")
                                    .label(i18n::tr("git.cancel"))
                                    .small()
                                    .flex_fill()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_resolve(cx)),
                                    ),
                            ),
                    )
            });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(shell.gap))
                .p(px(shell.panel_padding))
                .border_t_1()
                .border_color(shell.border)
                .child(
                    div()
                        .text_color(theme.text_muted)
                        .whitespace_normal()
                        .child(format!(
                            "{} — {}",
                            row.label(),
                            view_model::conflict_text(kind)
                        )),
                )
                .child(buttons)
                .children(confirmation)
                .into_any_element(),
        )
    }

    fn diff_view(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let diff = self.diff.as_ref()?;
        let shell = theme.shell;
        let side = match diff.row.section {
            Section::Staged => i18n::tr("git.diff_staged"),
            Section::Changes | Section::Conflicts => i18n::tr("git.diff_unstaged"),
        };
        let count = diff.lines.len();
        let line_height = shell.ui_font_size + 6.0;
        let body: AnyElement = if count == 0 {
            div()
                .p(px(shell.panel_padding))
                .text_color(theme.text_muted)
                .child(i18n::tr("git.diff_empty"))
                .into_any_element()
        } else {
            uniform_list(
                "git-diff",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let theme = Theme::current(cx);
                    let shell = theme.shell;
                    let Some(diff) = this.diff.as_ref() else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|index| diff.lines.get(index))
                        .map(|(kind, text)| {
                            let color = match kind {
                                DiffLine::Added => shell.success,
                                DiffLine::Removed => shell.danger,
                                DiffLine::Hunk => shell.info,
                                DiffLine::Header => theme.text_muted,
                                DiffLine::Context => theme.text,
                            };
                            div()
                                .h(px(line_height))
                                .w_full()
                                .px(px(shell.panel_padding))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font(gpui::Font {
                                    fallbacks: Some(theme.mono_font_fallbacks.clone()),
                                    ..gpui::font(theme.mono_font.clone())
                                })
                                .text_color(color)
                                .child(text.clone())
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .min_h_0()
            .w_full()
            .into_any_element()
        };
        Some(
            div()
                .flex_none()
                .h(px(240.0))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(shell.border)
                .child(
                    div()
                        .flex_none()
                        .px(px(shell.panel_padding))
                        .py(px(shell.gap))
                        .text_color(theme.text_muted)
                        .whitespace_normal()
                        .child(format!("{} · {side}", diff.row.label())),
                )
                .child(body)
                .children(diff.truncated.then(|| {
                    div()
                        .flex_none()
                        .px(px(shell.panel_padding))
                        .py(px(shell.gap))
                        .text_color(shell.warning)
                        .child(i18n::tr("git.diff_truncated"))
                }))
                .into_any_element(),
        )
    }

    fn ready(&self, status: &RepoStatus, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(theme.shell.ui_font_size))
            .child(self.header(cx))
            .child(self.branch_block(status, theme))
            .child(self.commit_block(theme, cx))
            .children(self.running_line(theme, cx))
            .children(self.notice_line(theme, cx))
            .children(self.repository_offer(status, theme, cx))
            .children(
                self.pending_push
                    .as_ref()
                    .map(|plan| self.push_confirmation(plan, theme, cx)),
            )
            .child(self.file_list(cx))
            .children(self.conflict_bar(theme, cx))
            .children(self.diff_view(theme, cx))
            .into_any_element()
    }
}

/// The button that opens the sign-in dialog.
fn sign_in_button(cx: &mut Context<GitPanel>) -> Button {
    Button::new("git-sign-in")
        .label(i18n::tr("github.sign_in"))
        .primary()
        .small()
        .on_click(cx.listener(|_, _, window, cx| github::sign_in(window, cx)))
}

/// The button that initializes a local Git repository in the workspace root.
fn init_repository_button(cx: &mut Context<GitPanel>) -> Button {
    Button::new("git-init-repository")
        .label(i18n::tr("git.init_repository"))
        .primary()
        .on_click(cx.listener(|this, _, _, cx| this.init_repository(cx)))
}

/// The button that starts creating a repository on GitHub for the workspace.
fn create_repository_button(cx: &mut Context<GitPanel>) -> Button {
    Button::new("git-create-repository")
        .label(i18n::tr("github.create_repository"))
        .on_click(cx.listener(|this, _, window, cx| this.create_repository(window, cx)))
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let status = match &self.load {
            Load::Ready { status, .. } => Some((**status).clone()),
            _ => None,
        };
        let body = if let Some(status) = status {
            self.ready(&status, &theme, cx)
        } else {
            match &self.load {
                Load::Pending => {
                    Self::centered(EmptyState::new(Icon::GitBranch, i18n::tr("git.loading")))
                }
                Load::NoRepo => {
                    let mut actions = div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(theme.shell.gap))
                        .child(init_repository_button(cx));
                    if github::PLUGIN.enabled(cx) && github::is_signed_in(cx) {
                        actions = actions.child(create_repository_button(cx));
                    }
                    let state = EmptyState::new(Icon::GitBranch, i18n::tr("git.no_repo_title"))
                        .description(i18n::tr("git.no_repo_description"))
                        .action(actions);
                    Self::centered(state)
                }
                Load::GitMissing => Self::centered(
                    EmptyState::new(Icon::Warning, i18n::tr("git.missing_title"))
                        .description(i18n::tr("git.missing_description")),
                ),
                Load::Failed(detail) => Self::centered(
                    EmptyState::new(Icon::Warning, i18n::tr("git.failed_title"))
                        .description(detail.clone()),
                ),
                Load::Ready { .. } => div().into_any_element(),
            }
        };
        let publish = crate::action_registry::registry()
            .descriptor(crate::action_registry::SITE_PUBLISH_ID)
            .filter(|_| crate::shell::site_publish::PLUGIN.enabled(cx))
            .map(|action| {
                Button::new("git-panel-publish-site")
                    .label(if self.published_site.is_some() {
                        i18n::tr("site_publish.publish_again")
                    } else {
                        action.title()
                    })
                    .on_click(move |_, window, cx| {
                        window
                            .dispatch_action(Box::new(crate::shell::site_publish::PublishSite), cx);
                    })
            });
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(div().flex_1().min_h_0().child(body))
            .children(publish.map(|button| {
                div()
                    .px(px(theme.shell.panel_padding))
                    .pb(px(theme.shell.gap))
                    .children(self.published_site.as_ref().map(|record| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(theme.shell.gap))
                            .child(crate::shell::site_publish::publication_age(record))
                            .child(div().truncate().child(record.title.clone()))
                            .children(
                                record
                                    .url
                                    .as_ref()
                                    .map(|url| div().truncate().child(url.clone())),
                            )
                    }))
                    .child(button)
            }))
            .into_any_element()
    }
}
